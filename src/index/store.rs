//! SQLite storage of the index. See `super` for the contract.

use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use rusqlite::{Connection, OpenFlags, Row, params};

use super::{FileRecord, from_nanos, to_nanos};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE COLLATE NOCASE,
    parent_key TEXT,
    name TEXT,
    is_dir INT,
    is_link INT,
    size INT,
    modified INT,
    created INT,
    attributes INT
);
CREATE INDEX IF NOT EXISTS files_parent ON files(parent_key);
CREATE TABLE IF NOT EXISTS roots(path TEXT PRIMARY KEY COLLATE NOCASE, complete INT);
-- Only narrows the candidates: no positions, no copy of the text. Matches are
-- confirmed by reading the files, so the index stays near 0.2x the text.
CREATE VIRTUAL TABLE IF NOT EXISTS texts USING fts5(
    body,
    tokenize='trigram remove_diacritics 1',
    content='',
    contentless_delete=1,
    detail=none
);
-- Names, so name searches skip most rows instead of reading them all.
CREATE VIRTUAL TABLE IF NOT EXISTS names USING fts5(
    name,
    tokenize='trigram remove_diacritics 1',
    content='',
    contentless_delete=1,
    detail=none
);
";

/// Bumped when the schema changes; an older index is dropped and built again.
const VERSION: i64 = 3;

/// Matches `path` equal to ?1 or inside the range ?2..?3 of its descendants
/// (see `under`). Unlike LIKE, a range uses the index on `path`.
const UNDER: &str = "(path = ?1 OR (path >= ?2 AND path < ?3))";

const COLUMNS: &str = "path, name, is_dir, is_link, size, modified, created, attributes";

/// One connection to the index database.
pub struct Store {
    conn: Connection,
    /// The database file, so other threads can open readers on it.
    path: PathBuf,
}

impl Store {
    /// Opens (creating if needed) the writable index.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            not_content_indexed(dir);
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != VERSION {
            // auto_vacuum only changes on an empty database followed by VACUUM.
            conn.execute_batch(
                "DROP TABLE IF EXISTS texts; DROP TABLE IF EXISTS names; DROP TABLE IF EXISTS files; DROP TABLE IF EXISTS roots;
                 PRAGMA auto_vacuum=INCREMENTAL; VACUUM;",
            )?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-8192;",
        )?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(&format!("PRAGMA user_version={VERSION}"))?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Read-only connection for searches.
    pub fn open_read_only(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Upserts records with their text and removes paths with everything under them, in one transaction.
    pub fn write_batch(
        &mut self,
        upserts: &[(FileRecord, Option<String>)],
        removals: &[PathBuf],
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO files(path, parent_key, name, is_dir, is_link, size, modified, created, attributes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(path) DO UPDATE SET path = excluded.path, parent_key = excluded.parent_key,
                   name = excluded.name, is_dir = excluded.is_dir, is_link = excluded.is_link,
                   size = excluded.size, modified = excluded.modified, created = excluded.created,
                   attributes = excluded.attributes
                 RETURNING id",
            )?;
            let mut drop_text = tx.prepare_cached("DELETE FROM texts WHERE rowid = ?1")?;
            let mut add_text =
                tx.prepare_cached("INSERT INTO texts(rowid, body) VALUES (?1, ?2)")?;
            let mut drop_name = tx.prepare_cached("DELETE FROM names WHERE rowid = ?1")?;
            let mut add_name =
                tx.prepare_cached("INSERT INTO names(rowid, name) VALUES (?1, ?2)")?;
            for (record, text) in upserts {
                let parent_key = record
                    .path
                    .parent()
                    .map(|p| p.to_string_lossy().to_lowercase());
                let id: i64 = upsert.query_row(
                    params![
                        record.path.to_string_lossy(),
                        parent_key,
                        record.name,
                        record.is_dir,
                        record.is_link,
                        i64::try_from(record.size).unwrap_or(i64::MAX),
                        to_nanos(record.modified),
                        to_nanos(record.created),
                        record.attributes,
                    ],
                    |row| row.get(0),
                )?;
                drop_text.execute([id])?;
                drop_name.execute([id])?;
                add_name.execute(params![id, record.name])?;
                if let Some(text) = text {
                    add_text.execute(params![id, text])?;
                }
            }
            let mut texts = tx.prepare_cached(&format!(
                "DELETE FROM texts WHERE rowid IN (SELECT id FROM files WHERE {UNDER})"
            ))?;
            let mut names = tx.prepare_cached(&format!(
                "DELETE FROM names WHERE rowid IN (SELECT id FROM files WHERE {UNDER})"
            ))?;
            let mut files = tx.prepare_cached(&format!("DELETE FROM files WHERE {UNDER}"))?;
            for path in removals {
                let range = under(path);
                texts.execute(params![range.0, range.1, range.2])?;
                names.execute(params![range.0, range.1, range.2])?;
                files.execute(params![range.0, range.1, range.2])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    /// (size, modified nanos) of a stored path.
    pub fn stamp(&self, path: &Path) -> anyhow::Result<Option<(u64, Option<i64>)>> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT size, modified FROM files WHERE path = ?1")?;
        let mut rows = statement.query([path.to_string_lossy()])?;
        Ok(match rows.next()? {
            Some(row) => Some((row.get::<_, i64>(0)?.max(0) as u64, row.get(1)?)),
            None => None,
        })
    }

    #[cfg(test)]
    /// All stored paths under root, root included.
    pub fn paths_under(&self, root: &Path) -> anyhow::Result<Vec<PathBuf>> {
        let mut statement = self
            .conn
            .prepare_cached(&format!("SELECT path FROM files WHERE {UNDER}"))?;
        let range = under(root);
        let paths = statement
            .query_map(params![range.0, range.1, range.2], |row| {
                row.get::<_, String>(0)
            })?
            .map(|path| path.map(PathBuf::from))
            .collect::<Result<_, _>>()?;
        Ok(paths)
    }

    /// Another, read-only connection to the same database, for a worker thread.
    pub fn reader(&self) -> anyhow::Result<Self> {
        Self::open_read_only(&self.path)
    }

    /// Path, size and modified nanos of the stored items directly inside `folder`.
    pub fn children(&self, folder: &Path) -> anyhow::Result<Vec<(PathBuf, u64, Option<i64>)>> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT path, size, modified FROM files WHERE parent_key = ?1")?;
        let rows = statement.query_map([folder.to_string_lossy().to_lowercase()], |row| {
            Ok((
                PathBuf::from(row.get::<_, String>(0)?),
                row.get::<_, i64>(1)?.max(0) as u64,
                row.get(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records under root, narrowed by FTS5 expressions on the text and on the
    /// name when given. A match only means the file may contain the text:
    /// callers confirm it.
    pub fn candidates(
        &self,
        root: &Path,
        fts: Option<&str>,
        names: Option<&str>,
        each: &mut dyn FnMut(FileRecord) -> bool,
    ) -> anyhow::Result<()> {
        let mut sql = format!("SELECT {COLUMNS} FROM files WHERE {UNDER}");
        if fts.is_some() {
            sql.push_str(" AND id IN (SELECT rowid FROM texts WHERE texts MATCH :texts)");
        }
        if names.is_some() {
            sql.push_str(" AND id IN (SELECT rowid FROM names WHERE names MATCH :names)");
        }
        let mut statement = self.conn.prepare_cached(&sql)?;
        let range = under(root);
        let mut values: Vec<(&str, &dyn rusqlite::ToSql)> =
            vec![("?1", &range.0), ("?2", &range.1), ("?3", &range.2)];
        if let Some(fts) = &fts {
            values.push((":texts", fts));
        }
        if let Some(names) = &names {
            values.push((":names", names));
        }
        let mut rows = statement.query(values.as_slice())?;
        while let Some(row) = rows.next()? {
            if !each(record(row)?) {
                break;
            }
        }
        Ok(())
    }

    /// While on, segments are not merged after each write, which makes a first
    /// walk much faster. Turn off (and `optimize`) when done.
    pub fn set_bulk(&mut self, on: bool) -> anyhow::Result<()> {
        let automerge = if on { 0 } else { 4 };
        for table in ["texts", "names"] {
            self.conn.execute(
                &format!("INSERT INTO {table}({table}, rank) VALUES('automerge', ?1)"),
                [automerge],
            )?;
        }
        Ok(())
    }

    /// Merges the index into its smallest form and gives freed pages back. For idle time.
    pub fn optimize(&mut self) -> anyhow::Result<()> {
        self.conn.execute_batch(
            "INSERT INTO texts(texts) VALUES('optimize');
             INSERT INTO names(names) VALUES('optimize'); PRAGMA incremental_vacuum;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        Ok(())
    }

    pub fn roots(&self) -> anyhow::Result<Vec<(PathBuf, bool)>> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT path, complete FROM roots")?;
        let roots = statement
            .query_map([], |row| {
                Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        Ok(roots)
    }

    pub fn set_root(&mut self, root: &Path, complete: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO roots(path, complete) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET complete = excluded.complete",
            params![root.to_string_lossy(), complete],
        )?;
        Ok(())
    }

    /// Removes the root row and all files under it.
    pub fn remove_root(&mut self, root: &Path) -> anyhow::Result<()> {
        self.write_batch(&[], &[root.to_path_buf()])?;
        self.conn.execute(
            "DELETE FROM roots WHERE path = ?1",
            [root.to_string_lossy()],
        )?;
        Ok(())
    }
}

/// An FTS5 expression for text containing `text`: all its trigrams, ANDed.
/// The index keeps no positions, so it cannot match longer tokens itself.
/// Text shorter than 3 characters gives one token that matches nothing.
pub fn fts_literal(text: &str) -> String {
    let quote = |token: &str| format!("\"{}\"", token.replace('"', "\"\""));
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 3 {
        return quote(text);
    }
    let mut seen = std::collections::HashSet::new();
    chars
        .windows(3)
        .map(|w| w.iter().collect::<String>())
        .filter(|t| seen.insert(t.clone()))
        .map(|t| quote(&t))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Parameters for `UNDER`: the path itself, then the bounds of its
/// descendants. With a separator at the end, everything inside sorts between
/// `path\` and `path]` (the character after `\`), also with NOCASE.
fn under(path: &Path) -> (String, String, String) {
    let exact = path.to_string_lossy().into_owned();
    let mut low = exact.clone();
    if !low.ends_with(MAIN_SEPARATOR) {
        low.push(MAIN_SEPARATOR);
    }
    let mut high = low.clone();
    high.pop();
    high.push(char::from_u32(MAIN_SEPARATOR as u32 + 1).unwrap_or(MAIN_SEPARATOR));
    (exact, low, high)
}

fn record(row: &Row) -> rusqlite::Result<FileRecord> {
    Ok(FileRecord {
        path: PathBuf::from(row.get::<_, String>(0)?),
        name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        is_dir: row.get(2)?,
        is_link: row.get(3)?,
        size: row.get::<_, i64>(4)?.max(0) as u64,
        modified: from_nanos(row.get(5)?),
        created: from_nanos(row.get(6)?),
        attributes: row.get(7)?,
    })
}

/// Keeps Windows Search from indexing the index (best effort).
#[cfg(windows)]
fn not_content_indexed(dir: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        SetFileAttributesW,
    };
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives both calls.
    unsafe {
        let current = GetFileAttributesW(wide.as_ptr());
        if current != INVALID_FILE_ATTRIBUTES {
            SetFileAttributesW(wide.as_ptr(), current | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED);
        }
    }
}

#[cfg(not(windows))]
fn not_content_indexed(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store(name: &str) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "fm-store-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&dir.join("index.db")).unwrap();
        (store, dir)
    }

    fn rec(path: &Path, size: u64) -> FileRecord {
        FileRecord {
            path: path.to_path_buf(),
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            is_dir: false,
            is_link: false,
            size,
            modified: Some(UNIX_EPOCH + Duration::from_secs(1000)),
            created: None,
            attributes: 0,
        }
    }

    fn collect(store: &Store, root: &Path, fts: Option<&str>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        store
            .candidates(root, fts, None, &mut |r| {
                out.push(r.path);
                true
            })
            .unwrap();
        out.sort();
        out
    }

    #[test]
    fn upsert_stamp_and_remove_with_children() {
        let (mut store, dir) = temp_store("batch");
        let root = dir.join("a");
        let sub = root.join("sub");
        let file = sub.join("f.txt");
        let other = root.join("g.txt");
        store
            .write_batch(
                &[
                    (rec(&root, 0), None),
                    (rec(&sub, 0), None),
                    (rec(&file, 5), Some("hello world".into())),
                    (rec(&other, 7), Some("goodbye".into())),
                ],
                &[],
            )
            .unwrap();
        assert_eq!(
            store.stamp(&file).unwrap(),
            Some((5, Some(1_000_000_000_000)))
        );
        // Upsert replaces size and text.
        store
            .write_batch(&[(rec(&file, 9), Some("changed text".into()))], &[])
            .unwrap();
        assert_eq!(store.stamp(&file).unwrap().unwrap().0, 9);
        assert!(collect(&store, &root, Some(&fts_literal("hello"))).is_empty());
        assert_eq!(collect(&store, &root, Some(&fts_literal("anged"))).len(), 1);

        store.write_batch(&[], std::slice::from_ref(&sub)).unwrap();
        assert_eq!(store.stamp(&file).unwrap(), None);
        assert_eq!(store.stamp(&sub).unwrap(), None);
        let mut left = store.paths_under(&root).unwrap();
        left.sort();
        assert_eq!(left, vec![root.clone(), other.clone()]);
        assert!(collect(&store, &root, Some(&fts_literal("anged"))).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn candidates_match_trigram_text() {
        let (mut store, dir) = temp_store("fts");
        let root = dir.join("r");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        store
            .write_batch(
                &[
                    (rec(&a, 1), Some("The quick \"brown\" fox".into())),
                    (rec(&b, 1), Some("lazy dog".into())),
                ],
                &[],
            )
            .unwrap();
        let hits = collect(&store, &root, Some(&fts_literal("\"brown\"")));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0], a);
        let both = format!("{} AND {}", fts_literal("qui"), fts_literal("fox"));
        assert_eq!(collect(&store, &root, Some(&both)).len(), 1);
        let all = collect(&store, &root, None);
        assert_eq!(all.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn paths_under_ignores_sibling_prefixes() {
        let (mut store, dir) = temp_store("prefix");
        let a = dir.join("a");
        let ab = dir.join("ab");
        let a_under = dir.join("a_x");
        store
            .write_batch(
                &[
                    (rec(&a, 0), None),
                    (rec(&a.join("in.txt"), 0), None),
                    (rec(&ab, 0), None),
                    (rec(&ab.join("out.txt"), 0), None),
                    (rec(&a_under, 0), None),
                ],
                &[],
            )
            .unwrap();
        let mut paths = store.paths_under(&a).unwrap();
        paths.sort();
        assert_eq!(paths, vec![a.clone(), a.join("in.txt")]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn roots_and_remove_root() {
        let (mut store, dir) = temp_store("roots");
        let a = dir.join("a");
        let ab = dir.join("ab");
        store.set_root(&a, false).unwrap();
        store.set_root(&ab, true).unwrap();
        store.set_root(&a, true).unwrap();
        store
            .write_batch(
                &[
                    (rec(&a.join("x.txt"), 0), Some("abc".into())),
                    (rec(&ab.join("y.txt"), 0), Some("abc".into())),
                ],
                &[],
            )
            .unwrap();
        let mut roots = store.roots().unwrap();
        roots.sort();
        assert_eq!(roots, vec![(a.clone(), true), (ab.clone(), true)]);
        store.remove_root(&a).unwrap();
        assert_eq!(store.roots().unwrap(), vec![(ab.clone(), true)]);
        assert!(store.paths_under(&a).unwrap().is_empty());
        assert_eq!(store.paths_under(&ab).unwrap(), vec![ab.join("y.txt")]);
        assert_eq!(collect(&store, &dir, Some(&fts_literal("abc"))).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
