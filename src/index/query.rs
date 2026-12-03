//! Answers a `search::Query` from the index. See `super` for the contract.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

use super::FileRecord;
use super::store::{Store, fts_literal};
use crate::search::{self, Hit, Limits, Query, Stat, TagLookup};

const BATCH: usize = 50;
const HIDDEN: u32 = 0x2;
const SYSTEM: u32 = 0x4;

/// Answers a search from the index. Call only when `covered` holds. Errors
/// (including "needs live search") mean the caller should walk the disk instead.
pub fn search(
    roots: &[PathBuf],
    query: &Query,
    limits: Limits,
    cancelled: &AtomicBool,
    tags: &(dyn TagLookup + Sync),
    found: &mut dyn FnMut(Vec<Hit>),
) -> Result<()> {
    let store = Store::open_read_only(&super::index_path())?;
    search_in(&store, roots, query, limits, cancelled, tags, found)
}

/// True when every root is equal to or inside one of `ready`.
pub fn covered(roots: &[PathBuf], ready: &[PathBuf]) -> bool {
    !roots.is_empty()
        && roots
            .iter()
            .all(|root| ready.iter().any(|r| inside(root, r)))
}

/// `path` equals `root` or lies under it, ignoring case and trailing separators.
fn inside(path: &Path, root: &Path) -> bool {
    let key = |p: &Path| {
        let text = dunce::simplified(p).to_string_lossy().to_lowercase();
        text.trim_end_matches(['\\', '/']).to_owned()
    };
    let (path, root) = (key(path), key(root));
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|rest| rest.starts_with(['\\', '/']))
}

/// FTS5 expression for the wanted literal terms. Err when content is wanted but
/// no term is long enough for the trigram index.
fn fts_expression(query: &Query) -> Result<Option<String>> {
    if !query.wants_content() {
        return Ok(None);
    }
    let terms: Vec<String> = query
        .literal_terms()
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .map(|t| fts_literal(t))
        .collect();
    if terms.is_empty() {
        return Err(anyhow!("needs live search"));
    }
    Ok(Some(terms.join(" AND ")))
}

/// FTS5 expression for the texts every matching name contains, if any is long
/// enough for the trigram index.
fn names_expression(query: &Query) -> Option<String> {
    let terms: Vec<String> = query
        .name_terms()
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .map(|t| fts_literal(t))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

/// The checks that need no file: hidden, system, names, sizes, dates, tags.
fn prefilter(
    record: &FileRecord,
    query: &Query,
    limits: Limits,
    tags: &dyn TagLookup,
) -> Option<Stat> {
    let hidden = record.name.starts_with('.') || record.attributes & HIDDEN != 0;
    if (!limits.include_hidden && hidden)
        || (!limits.include_system && record.attributes & SYSTEM != 0)
    {
        return None;
    }
    let stat = Stat {
        is_dir: record.is_dir,
        is_link: record.is_link,
        size: record.size,
        modified: record.modified,
        created: record.created,
        attributes: record.attributes,
    };
    query
        .matches_stat(&record.path, &record.name, &stat, tags)
        .then_some(stat)
}

/// Reads a candidate: the index only narrows them, the file itself decides.
fn confirm(
    record: &FileRecord,
    query: &Query,
    limits: Limits,
    cancelled: &AtomicBool,
) -> Option<Option<(u64, String)>> {
    let metadata = std::fs::metadata(&record.path).ok()?;
    let text =
        super::extract::document_text(&record.path, &metadata, limits.content_bytes, cancelled)?;
    query.matches_text(&text)
}

fn make_hit(record: FileRecord, stat: &Stat, snippet: Option<(u64, String)>) -> Hit {
    // Only the name; the path is in the entry.
    let name = record.name.clone();
    Hit {
        entry: search::hit_entry(record.path, name, stat),
        snippet,
    }
}

/// Collects hits into batches for `found`, up to the result limit.
struct Output<'a> {
    found: &'a mut dyn FnMut(Vec<Hit>),
    batch: Vec<Hit>,
    count: usize,
    last_sent: Instant,
    limits: Limits,
    cancelled: &'a AtomicBool,
}

impl Output<'_> {
    fn done(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.count >= self.limits.results
    }

    fn push(&mut self, hit: Hit) {
        if self.done() {
            return;
        }
        self.batch.push(hit);
        self.count += 1;
        if self.batch.len() >= BATCH || self.last_sent.elapsed() > Duration::from_millis(200) {
            (self.found)(std::mem::take(&mut self.batch));
            self.last_sent = Instant::now();
        }
    }

    fn finish(mut self) {
        if !self.batch.is_empty() && !self.cancelled.load(Ordering::Relaxed) {
            (self.found)(std::mem::take(&mut self.batch));
        }
    }
}

/// `search` against an open store. Candidates whose content has to be read
/// are confirmed on several threads: reading files is the slow part.
fn search_in(
    store: &Store,
    roots: &[PathBuf],
    query: &Query,
    limits: Limits,
    cancelled: &AtomicBool,
    tags: &(dyn TagLookup + Sync),
    found: &mut dyn FnMut(Vec<Hit>),
) -> Result<()> {
    let fts = fts_expression(query)?;
    let names = names_expression(query);
    let mut out = Output {
        found,
        batch: Vec::new(),
        count: 0,
        last_sent: Instant::now(),
        limits,
        cancelled,
    };
    let each_root = |each: &mut dyn FnMut(FileRecord) -> bool| -> Result<()> {
        for root in roots {
            let root_key = dunce::simplified(root);
            store.candidates(root_key, fts.as_deref(), names.as_deref(), &mut |record| {
                // The root itself is not a result.
                inside(root_key, &record.path) || each(record)
            })?;
        }
        Ok(())
    };
    if !query.wants_content() {
        each_root(&mut |record| {
            if let Some(stat) = prefilter(&record, query, limits, tags) {
                out.push(make_hit(record, &stat, None));
            }
            !out.done()
        })?;
        out.finish();
        return Ok(());
    }
    let workers = super::WORKERS;
    let (jobs, queue) = sync_channel::<(FileRecord, Stat)>(workers * 4);
    let queue = Mutex::new(queue);
    let (hits, results) = channel::<Hit>();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let (hits, queue) = (hits.clone(), &queue);
            scope.spawn(move || {
                loop {
                    let job = queue
                        .lock()
                        .map_err(|_| ())
                        .and_then(|q| q.recv().map_err(|_| ()));
                    let Ok((record, stat)) = job else { break };
                    if cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(snippet) = confirm(&record, query, limits, cancelled)
                        && hits.send(make_hit(record, &stat, snippet)).is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(hits);
        let result = each_root(&mut |record| {
            while let Ok(hit) = results.try_recv() {
                out.push(hit);
            }
            if out.done() {
                return false;
            }
            match prefilter(&record, query, limits, tags) {
                Some(stat) => jobs.send((record, stat)).is_ok(),
                None => true,
            }
        });
        // Workers finish the queued candidates, then stop.
        drop(jobs);
        for hit in results.iter() {
            out.push(hit);
        }
        out.finish();
        result
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn covered_ignores_case_and_respects_boundaries() {
        let ready = [PathBuf::from(r"C:\a")];
        assert!(covered(&[PathBuf::from(r"c:\A")], &ready));
        assert!(covered(&[PathBuf::from(r"C:\a\b")], &ready));
        assert!(!covered(&[PathBuf::from(r"C:\ab")], &ready));
        assert!(!covered(
            &[PathBuf::from(r"C:\a\b"), PathBuf::from(r"D:\x")],
            &ready
        ));
        assert!(covered(&[PathBuf::from(r"C:\x")], &[PathBuf::from(r"C:\")]));
        assert!(!covered(&[], &ready));
    }

    fn record(root: &Path, name: &str, is_dir: bool) -> FileRecord {
        FileRecord {
            path: if name.is_empty() {
                root.to_path_buf()
            } else {
                root.join(name)
            },
            name: name.to_owned(),
            is_dir,
            is_link: false,
            size: 10,
            modified: Some(SystemTime::now()),
            created: None,
            attributes: 0,
        }
    }

    #[test]
    fn searches_stored_records() {
        let dir = std::env::temp_dir().join(format!("fm-query-test-{}", std::process::id()));
        let root = dir.join("root");
        // Content matches are confirmed on disk, so the files must exist.
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "hello index world").unwrap();
        std::fs::write(root.join("other.txt"), "nothing here").unwrap();
        std::fs::write(root.join(".hidden.txt"), "hello again").unwrap();
        let mut store = Store::open(&dir.join("index.db")).unwrap();
        store
            .write_batch(
                &[
                    (record(&root, "", true), None),
                    (
                        record(&root, "notes.txt", false),
                        Some("hello index world".into()),
                    ),
                    (
                        record(&root, "other.txt", false),
                        Some("nothing here".into()),
                    ),
                    (
                        record(&root, ".hidden.txt", false),
                        Some("hello again".into()),
                    ),
                ],
                &[],
            )
            .unwrap();
        let limits = Limits {
            results: 100,
            content_bytes: 1 << 20,
            include_hidden: false,
            include_system: false,
            skip_common: false,
        };
        let run = |text: &str| {
            let query = Query::parse(text).unwrap();
            let mut names = Vec::new();
            let no_tags = |_: &Path, _: &str| false;
            search_in(
                &store,
                std::slice::from_ref(&root),
                &query,
                limits,
                &AtomicBool::new(false),
                &no_tags,
                &mut |hits| names.extend(hits.into_iter().map(|h| h.entry.name)),
            )
            .map(|()| {
                names.sort();
                names
            })
        };
        assert_eq!(run("content:hello").unwrap(), ["notes.txt"]);
        assert_eq!(run("txt").unwrap(), ["notes.txt", "other.txt"]);
        assert!(run("content:hi").is_err());
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
