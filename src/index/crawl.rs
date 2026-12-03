//! First walk of a root into the index.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;

use ignore::{WalkBuilder, WalkState};

use super::store::Store;
use super::{FileRecord, Options, extract};
use crate::search::{COMMON_FOLDERS, lower_priority};

/// Items written per transaction, unless their text reaches `BATCH_BYTES` first.
const BATCH: usize = 2000;
const BATCH_BYTES: usize = 16 << 20;

/// Walks `root` into `store` with the same filters as live search, then marks
/// it complete. Workers extract text; this thread owns the store and writes.
pub fn crawl(
    store: &mut Store,
    root: &Path,
    options: Options,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> anyhow::Result<()> {
    let walker = WalkBuilder::new(root)
        .standard_filters(false)
        .follow_links(false)
        .threads(super::WORKERS)
        .filter_entry(move |item| {
            // The root itself is always walked.
            item.depth() == 0
                || item.metadata().map_or(true, |m| {
                    wanted(&item.file_name().to_string_lossy(), &m, options)
                })
        })
        .build_parallel();
    let (sender, records) = sync_channel::<(FileRecord, Option<String>)>(64);
    store.set_bulk(true)?;
    let mut done = 0u64;
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            walker.run(|| {
                let sender = sender.clone();
                let mut lowered = false;
                Box::new(move |item| {
                    if !lowered {
                        lower_priority();
                        lowered = true;
                    }
                    if cancelled.load(Ordering::Relaxed) {
                        return WalkState::Quit;
                    }
                    let Ok(item) = item else {
                        return WalkState::Continue;
                    };
                    let Ok(metadata) = item.metadata() else {
                        return WalkState::Continue;
                    };
                    let text = if metadata.is_file() {
                        extract::document_text(
                            item.path(),
                            &metadata,
                            options.content_bytes,
                            cancelled,
                        )
                    } else {
                        None
                    };
                    let record = FileRecord::from_metadata(item.path(), &metadata);
                    // A closed receiver means the writer failed or stopped.
                    match sender.send((record, text)) {
                        Ok(()) => WalkState::Continue,
                        Err(_) => WalkState::Quit,
                    }
                })
            });
        });
        // `records` is moved in so it drops on error, which stops the walkers.
        let records = records;
        let mut batch = Vec::with_capacity(BATCH);
        let mut bytes = 0;
        for record in records.iter() {
            bytes += record.1.as_ref().map_or(0, String::len);
            batch.push(record);
            if batch.len() >= BATCH || bytes >= BATCH_BYTES {
                bytes = 0;
                store.write_batch(&batch, &[])?;
                done += batch.len() as u64;
                batch.clear();
                progress(done);
            }
        }
        if !batch.is_empty() {
            store.write_batch(&batch, &[])?;
            done += batch.len() as u64;
            progress(done);
        }
        anyhow::Ok(())
    });
    // Merging stays off only for the walk; `optimize` follows when it ends.
    store.set_bulk(false)?;
    result?;
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    store.set_root(root, true)
}

/// Whether an item belongs in the index, from its own name and metadata.
pub fn wanted(name: &str, metadata: &std::fs::Metadata, options: Options) -> bool {
    if options.skip_common
        && metadata.is_dir()
        && COMMON_FOLDERS.iter().any(|c| name.eq_ignore_ascii_case(c))
    {
        return false;
    }
    (options.include_hidden || !crate::fs::is_hidden(name, metadata))
        && (options.include_system || !crate::fs::is_system(metadata))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::store::fts_literal;

    #[test]
    fn crawls_tree_into_store() -> anyhow::Result<()> {
        let unique = format!(
            "fm-crawl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        let base = std::env::temp_dir().join(unique);
        let root = base.join("tree");
        std::fs::create_dir_all(root.join("sub"))?;
        std::fs::create_dir_all(root.join("node_modules"))?;
        std::fs::write(root.join("a.txt"), "hello indexed world")?;
        std::fs::write(root.join("sub").join("b.txt"), "other text")?;
        std::fs::write(root.join("node_modules").join("c.txt"), "hello skipped")?;
        std::fs::write(root.join(".hidden.txt"), "hello hidden")?;

        let mut store = Store::open(&base.join("index.db"))?;
        let options = Options {
            content_bytes: 1 << 20,
            include_hidden: false,
            include_system: false,
            skip_common: true,
        };
        let mut last = 0;
        crawl(
            &mut store,
            &root,
            options,
            &AtomicBool::new(false),
            &mut |d| last = d,
        )?;

        let paths = store.paths_under(&root)?;
        // root, sub, a.txt, sub/b.txt
        assert_eq!(paths.len(), 4, "{paths:?}");
        assert_eq!(last, 4);
        let mut names = Vec::new();
        store.candidates(&root, Some(&fts_literal("hello")), None, &mut |record| {
            names.push(record.name);
            true
        })?;
        assert_eq!(names, ["a.txt"]);
        assert!(store.roots()?.iter().any(|(_, complete)| *complete));

        drop(store);
        let _ = std::fs::remove_dir_all(&base);
        Ok(())
    }
}
