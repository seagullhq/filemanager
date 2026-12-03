//! Catches the index up with the disk: after a restart (`reconcile`) and for
//! paths reported by the watcher (`refresh_paths`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use ignore::WalkBuilder;

use super::store::Store;
use super::{FileRecord, Options, crawl, extract, to_nanos};

/// Records written per transaction.
const BATCH: usize = 500;

/// Brings a complete root up to date after the app was closed: walks the
/// disk, re-extracts new or changed items and removes the vanished ones.
pub fn reconcile(
    store: &mut Store,
    root: &Path,
    options: Options,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    crate::search::lower_priority();
    let root = dunce::simplified(root).to_path_buf();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    seen.insert(root.clone());
    let mut upserts = Vec::new();
    let mut done = 0u64;

    let walker = WalkBuilder::new(&root)
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            entry.depth() == 0
                || entry.metadata().is_ok_and(|metadata| {
                    crawl::wanted(&entry.file_name().to_string_lossy(), &metadata, options)
                })
        })
        .build();
    for entry in walker {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Ok(entry) = entry else { continue };
        if entry.depth() == 0 {
            continue;
        }
        let path = dunce::simplified(entry.path()).to_path_buf();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let record = FileRecord::from_metadata(&path, &metadata);
        seen.insert(record.path.clone());
        done += 1;
        if store.stamp(&record.path)? == Some((record.size, to_nanos(record.modified))) {
            continue;
        }
        let text = if record.is_dir {
            None
        } else {
            extract::document_text(&path, &metadata, options.content_bytes, cancelled)
        };
        upserts.push((record, text));
        if upserts.len() >= BATCH {
            store.write_batch(&upserts, &[])?;
            upserts.clear();
            progress(done);
        }
    }
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }

    let removals: Vec<PathBuf> = store
        .paths_under(&root)?
        .into_iter()
        .filter(|path| !seen.contains(path))
        .collect();
    store.write_batch(&upserts, &removals)?;
    progress(done);
    Ok(())
}

/// Re-checks paths reported by the watcher: existing and wanted ones are
/// upserted with fresh text, the rest removed.
pub fn refresh_paths(
    store: &mut Store,
    paths: &[PathBuf],
    options: Options,
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut upserts = Vec::new();
    let mut removals = Vec::new();
    for path in paths {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let path = dunce::simplified(path).to_path_buf();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                removals.push(path);
                continue;
            }
        };
        let record = FileRecord::from_metadata(&path, &metadata);
        if !crawl::wanted(&record.name, &metadata, options) {
            removals.push(path);
            continue;
        }
        let text = if record.is_dir {
            None
        } else {
            extract::document_text(&path, &metadata, options.content_bytes, cancelled)
        };
        upserts.push((record, text));
    }
    store.write_batch(&upserts, &removals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn options() -> Options {
        Options {
            content_bytes: 1 << 20,
            include_hidden: true,
            include_system: true,
            skip_common: false,
        }
    }

    #[test]
    fn reconcile_follows_disk_changes() -> Result<()> {
        let base = std::env::temp_dir().join(format!("fm-reconcile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(root.join("sub"))?;
        fs::write(root.join("keep.txt"), "alpha")?;
        fs::write(root.join("change.txt"), "beta")?;
        fs::write(root.join("sub").join("gone.txt"), "gamma")?;

        let mut store = Store::open(&base.join("index.db"))?;
        let cancelled = AtomicBool::new(false);
        crawl::crawl(&mut store, &root, options(), &cancelled, &mut |_| {})?;

        fs::write(root.join("change.txt"), "beta changed longer")?;
        fs::write(root.join("new.txt"), "delta")?;
        fs::remove_dir_all(root.join("sub"))?;
        reconcile(&mut store, &root, options(), &cancelled, &mut |_| {})?;

        let mut paths = store.paths_under(&root)?;
        paths.sort();
        let mut expected = vec![
            root.clone(),
            root.join("change.txt"),
            root.join("keep.txt"),
            root.join("new.txt"),
        ];
        expected.sort();
        assert_eq!(paths, expected);
        assert_eq!(
            store.stamp(&root.join("change.txt"))?.map(|s| s.0),
            Some(19)
        );

        let mut texts = Vec::new();
        store.candidates(
            &root,
            Some(&super::super::store::fts_literal("changed")),
            &mut |record| {
                texts.push(record.name);
                true
            },
        )?;
        assert_eq!(texts, vec!["change.txt".to_string()]);

        fs::remove_file(root.join("new.txt"))?;
        refresh_paths(&mut store, &[root.join("new.txt")], options(), &cancelled)?;
        assert_eq!(store.stamp(&root.join("new.txt"))?, None);

        drop(store);
        let _ = fs::remove_dir_all(&base);
        Ok(())
    }
}
