//! Recursive search that streams its results and can be cancelled.
//!
//! Query words are separated by spaces unless they are inside double quotes.
//! A quoted phrase matches names literally. Date words (`after:`, `before:`,
//! `date:A..B`) compare modification times in local time. Tag words (`tag:`)
//! are answered by a [`TagLookup`] that the caller provides.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use globset::{GlobBuilder, GlobMatcher};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::fs::Entry;

const BATCH: usize = 50;

/// Where a search stops.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub results: usize,
    /// Larger files are not searched for text.
    pub content_bytes: u64,
    pub include_hidden: bool,
    pub include_system: bool,
}

/// Answers whether a path carries a tag. The caller owns the tag storage.
/// Tag names in a query are lower case, so compare them without case.
pub trait TagLookup {
    fn has_tag(&self, path: &Path, tag: &str) -> bool;
}

impl<F: Fn(&Path, &str) -> bool> TagLookup for F {
    fn has_tag(&self, path: &Path, tag: &str) -> bool {
        self(path, tag)
    }
}

enum Name {
    Contains(String),
    Glob(GlobMatcher),
    Regex(Regex),
}

/// Every condition has to hold.
#[derive(Default)]
pub struct Query {
    names: Vec<Name>,
    extension: Option<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    /// Modified at or after this time.
    modified_from: Option<SystemTime>,
    /// Modified before this time.
    modified_until: Option<SystemTime>,
    content: Option<String>,
    /// Lower-case tag names. Each one has to be present.
    tags: Vec<String>,
}

fn parse_size(text: &str) -> Result<u64> {
    let text = text.to_lowercase();
    let (number, factor) = [
        ("kb", 1u64 << 10),
        ("mb", 1 << 20),
        ("gb", 1 << 30),
        ("b", 1),
    ]
    .iter()
    .find_map(|(unit, factor)| Some((text.strip_suffix(unit)?, *factor)))
    .unwrap_or((&text, 1));
    let number: u64 = number.parse().context("Sizes look like 10kb or 5mb")?;
    Ok(number.saturating_mul(factor))
}

/// Removes the double quotes from a word. Quotes only group words, so they
/// never appear in the value.
fn unquote(text: &str) -> String {
    text.chars().filter(|&c| c != '"').collect()
}

/// Splits the text into words. Spaces inside double quotes do not split.
/// Each word keeps its quote characters.
fn split_words(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if quoted {
        bail!("A quote is missing its closing quote");
    }
    if !word.is_empty() {
        words.push(word);
    }
    Ok(words)
}

/// The start of a local day, as a point in time.
fn start_of_day(date: Date) -> Result<SystemTime> {
    let zoned = date
        .at(0, 0, 0, 0)
        .to_zoned_datetime(TimeZone::system())
        .context("That date does not exist here")?;
    let nanos = zoned.timestamp().as_nanosecond();
    let magnitude = Duration::from_nanos(u64::try_from(nanos.unsigned_abs())?);
    let time = if nanos >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(magnitude)
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(magnitude)
    };
    time.context("That date is out of range")
}

fn parse_date(text: &str) -> Result<Date> {
    text.parse::<Date>()
        .with_context(|| format!("Dates look like 2026-01-31, not \"{text}\""))
}

/// The modification range of a `date:A..B` word, with both ends optional.
/// `B` is included in the range.
fn parse_date_range(text: &str) -> Result<(Option<SystemTime>, Option<SystemTime>)> {
    let (first, last) = text
        .split_once("..")
        .context("Date ranges look like 2026-01-01..2026-03-31")?;
    let from = match first {
        "" => None,
        date => Some(start_of_day(parse_date(date)?)?),
    };
    let until = match last {
        "" => None,
        date => {
            let next_day = parse_date(date)?.tomorrow()?;
            Some(start_of_day(next_day)?)
        }
    };
    Ok((from, until))
}

impl Query {
    /// Words separated by spaces, or phrases in double quotes. Plain words and
    /// globs (`*.rs`) match names. Also: `re:`, `ext:`, `size:>1mb`, `size:<1mb`,
    /// `days:7`, `content:`, `tag:`, `after:2026-01-01`, `before:2026-03-01`
    /// and `date:2026-01-01..2026-03-31`. `after:` includes its day, `before:`
    /// excludes its day, and a range includes its last day.
    pub fn parse(text: &str) -> Result<Self> {
        let mut query = Self::default();
        for raw in split_words(text)? {
            let quoted = raw.contains('"');
            // Quotes are kept in `raw` until here, so a value can hold spaces.
            if let Some(pattern) = raw.strip_prefix("re:") {
                let regex = RegexBuilder::new(&unquote(pattern))
                    .case_insensitive(true)
                    .build()?;
                query.names.push(Name::Regex(regex));
            } else if let Some(extension) = raw.strip_prefix("ext:") {
                query.extension = Some(unquote(extension).trim_start_matches('.').to_lowercase());
            } else if let Some(size) = raw.strip_prefix("size:>") {
                query.min_size = Some(parse_size(&unquote(size))?);
            } else if let Some(size) = raw.strip_prefix("size:<") {
                query.max_size = Some(parse_size(&unquote(size))?);
            } else if let Some(days) = raw.strip_prefix("days:") {
                let days: u64 = unquote(days).parse().context("days: needs a number")?;
                let age = Duration::from_secs(days.saturating_mul(24 * 60 * 60));
                query.narrow_from(SystemTime::now().checked_sub(age));
            } else if let Some(content) = raw.strip_prefix("content:") {
                query.content = Some(unquote(content).to_lowercase());
            } else if let Some(tag) = raw.strip_prefix("tag:") {
                let tag = unquote(tag).to_lowercase();
                if tag.is_empty() {
                    bail!("tag: needs a tag name");
                }
                query.tags.push(tag);
            } else if let Some(date) = raw.strip_prefix("after:") {
                query.narrow_from(Some(start_of_day(parse_date(&unquote(date))?)?));
            } else if let Some(date) = raw.strip_prefix("before:") {
                query.narrow_until(Some(start_of_day(parse_date(&unquote(date))?)?));
            } else if let Some(range) = raw.strip_prefix("date:") {
                let (from, until) = parse_date_range(&unquote(range))?;
                query.narrow_from(from);
                query.narrow_until(until);
            } else if quoted {
                // A phrase matches names literally, even with glob characters.
                let phrase = unquote(&raw);
                if !phrase.is_empty() {
                    query.names.push(Name::Contains(phrase.to_lowercase()));
                }
            } else if raw.contains(['*', '?']) {
                let glob = GlobBuilder::new(&raw).case_insensitive(true).build()?;
                query.names.push(Name::Glob(glob.compile_matcher()));
            } else {
                query.names.push(Name::Contains(raw.to_lowercase()));
            }
        }
        if query.is_empty_request(text) {
            bail!("Type something to search for");
        }
        Ok(query)
    }

    /// Keeps the later of the existing and the new lower bound.
    fn narrow_from(&mut self, time: Option<SystemTime>) {
        if let Some(time) = time {
            self.modified_from = Some(self.modified_from.map_or(time, |old| old.max(time)));
        }
    }

    /// Keeps the earlier of the existing and the new upper bound.
    fn narrow_until(&mut self, time: Option<SystemTime>) {
        if let Some(time) = time {
            self.modified_until = Some(self.modified_until.map_or(time, |old| old.min(time)));
        }
    }

    /// True when the text has no word that the query can match on.
    fn is_empty_request(&self, text: &str) -> bool {
        text.trim().is_empty()
            || (self.names.is_empty()
                && self.extension.is_none()
                && self.min_size.is_none()
                && self.max_size.is_none()
                && self.modified_from.is_none()
                && self.modified_until.is_none()
                && self.content.is_none()
                && self.tags.is_empty())
    }

    fn matches(
        &self,
        path: &Path,
        name: &str,
        metadata: &fs::Metadata,
        content_limit: u64,
        tags: &dyn TagLookup,
    ) -> bool {
        let lower = name.to_lowercase();
        let names = self.names.iter().all(|wanted| match wanted {
            Name::Contains(part) => lower.contains(part),
            Name::Glob(glob) => glob.is_match(name),
            Name::Regex(regex) => regex.is_match(name),
        });
        // Size, extension, dates and content describe files.
        let wants_file = self.extension.is_some()
            || self.min_size.is_some()
            || self.max_size.is_some()
            || self.content.is_some();
        names
            && (!wants_file || metadata.is_file())
            && self.extension.as_ref().is_none_or(|wanted| {
                path.extension()
                    .is_some_and(|e| e.to_string_lossy().to_lowercase() == *wanted)
            })
            && self.min_size.is_none_or(|size| metadata.len() > size)
            && self.max_size.is_none_or(|size| metadata.len() < size)
            && self.date_matches(metadata)
            && self.tags.iter().all(|tag| tags.has_tag(path, tag))
            // Last, because it reads the file.
            && self.content.as_ref().is_none_or(|text| contains_text(path, metadata, text, content_limit))
    }

    fn date_matches(&self, metadata: &fs::Metadata) -> bool {
        if self.modified_from.is_none() && self.modified_until.is_none() {
            return true;
        }
        let Ok(modified) = metadata.modified() else {
            return false;
        };
        self.modified_from.is_none_or(|from| modified >= from)
            && self.modified_until.is_none_or(|until| modified < until)
    }
}

fn contains_text(path: &Path, metadata: &fs::Metadata, wanted: &str, limit: u64) -> bool {
    metadata.len() <= limit
        && fs::read(path).is_ok_and(|bytes| {
            // A zero byte marks a binary file.
            !bytes.contains(&0)
                && String::from_utf8_lossy(&bytes)
                    .to_lowercase()
                    .contains(wanted)
        })
}

/// Walks `root` and passes the matches to `found` in batches. Links are not
/// followed and unreadable folders are skipped. `tags` answers the `tag:` words.
pub fn run_with_tags(
    root: &Path,
    query: &Query,
    limits: Limits,
    cancelled: &Arc<AtomicBool>,
    tags: &dyn TagLookup,
    mut found: impl FnMut(Vec<Entry>),
) {
    let mut batch = Vec::new();
    let mut count = 0;
    let mut last_sent = std::time::Instant::now();
    let walker = WalkDir::new(root).min_depth(1).into_iter();
    for item in walker.filter_entry(|item| {
        item.metadata().map_or(true, |m| {
            let name = item.file_name().to_string_lossy();
            (limits.include_hidden || !crate::fs::is_hidden(&name, &m))
                && (limits.include_system || !crate::fs::is_system(&m))
        })
    }) {
        if cancelled.load(Ordering::Relaxed) || count >= limits.results {
            break;
        }
        let Ok(item) = item else { continue };
        let Ok(metadata) = item.metadata() else {
            continue;
        };
        let name = item.file_name().to_string_lossy();
        if query.matches(item.path(), &name, &metadata, limits.content_bytes, tags) {
            batch.push(Entry {
                // Shows where the match is.
                name: relative(item.path(), root),
                path: item.path().to_path_buf(),
                is_dir: metadata.is_dir(),
                is_hidden: crate::fs::is_hidden(&name, &metadata),
                is_system: crate::fs::is_system(&metadata),
                is_link: metadata.is_symlink(),
                is_broken: false,
                size: metadata.len(),
                modified: metadata.modified().ok(),
                created: metadata.created().ok(),
            });
            count += 1;
        }
        let due = batch.len() >= BATCH || last_sent.elapsed() > Duration::from_millis(200);
        if due && !batch.is_empty() {
            found(std::mem::take(&mut batch));
            last_sent = std::time::Instant::now();
        }
    }
    if !batch.is_empty() {
        found(batch);
    }
}

fn relative(path: &Path, root: &Path) -> String {
    let relative: PathBuf = path.strip_prefix(root).unwrap_or(path).into();
    relative.to_string_lossy().into_owned()
}

/// A named search text that the user keeps. The text is parsed again when it runs.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub name: String,
    pub text: String,
}

/// The saved searches, in the order the user made them. Serialises as a JSON
/// array, so it can be stored as one settings value with `#[serde(default)]`.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SavedSearches(Vec<SavedSearch>);

impl SavedSearches {
    #[allow(dead_code)]
    pub fn items(&self) -> &[SavedSearch] {
        &self.0
    }

    #[allow(dead_code)]
    pub fn find(&self, name: &str) -> Option<&SavedSearch> {
        self.0
            .iter()
            .find(|item| item.name.eq_ignore_ascii_case(name))
    }

    /// Adds a search. The name must be new (case does not matter) and the text
    /// must parse as a query.
    #[allow(dead_code)]
    pub fn add(&mut self, name: &str, text: &str) -> Result<()> {
        let name = checked_name(name)?;
        if self.find(&name).is_some() {
            bail!("A saved search named \"{name}\" already exists");
        }
        Query::parse(text)?;
        self.0.push(SavedSearch {
            name,
            text: text.trim().to_string(),
        });
        Ok(())
    }

    /// Removes the search with this name (case does not matter).
    #[allow(dead_code)]
    pub fn remove(&mut self, name: &str) -> Result<()> {
        let index = self
            .0
            .iter()
            .position(|item| item.name.eq_ignore_ascii_case(name))
            .with_context(|| format!("No saved search named \"{name}\""))?;
        self.0.remove(index);
        Ok(())
    }

    /// Gives a search a new name. The new name must not belong to another search.
    /// Changing only the letter case of its own name is allowed.
    #[allow(dead_code)]
    pub fn rename(&mut self, name: &str, new_name: &str) -> Result<()> {
        let new_name = checked_name(new_name)?;
        let index = self
            .0
            .iter()
            .position(|item| item.name.eq_ignore_ascii_case(name))
            .with_context(|| format!("No saved search named \"{name}\""))?;
        let taken = self
            .0
            .iter()
            .enumerate()
            .any(|(other, item)| other != index && item.name.eq_ignore_ascii_case(&new_name));
        if taken {
            bail!("A saved search named \"{new_name}\" already exists");
        }
        self.0[index].name = new_name;
        Ok(())
    }
}

/// Trims a saved search name and refuses an empty one.
#[allow(dead_code)]
fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Enter a name for the saved search");
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(include_hidden: bool) -> Limits {
        Limits {
            results: 100,
            content_bytes: 1 << 20,
            include_hidden,
            include_system: false,
        }
    }

    /// A lookup for searches that use no tags.
    fn no_tags(_path: &Path, _tag: &str) -> bool {
        false
    }

    fn search(root: &Path, text: &str, hidden: bool) -> Vec<String> {
        search_with(root, text, hidden, &no_tags)
    }

    fn search_with(root: &Path, text: &str, hidden: bool, tags: &dyn TagLookup) -> Vec<String> {
        let mut names = Vec::new();
        run_with_tags(
            root,
            &Query::parse(text).unwrap(),
            limits(hidden),
            &Arc::default(),
            tags,
            |batch| names.extend(batch.into_iter().map(|e| e.name.replace('\\', "/"))),
        );
        names.sort();
        names
    }

    /// Local midnight plus `hours`, as a point in time for file times.
    fn local(date: &str, hours: i64) -> SystemTime {
        let date: Date = date.parse().unwrap();
        let base = start_of_day(date).unwrap();
        base + Duration::from_secs(hours as u64 * 3600)
    }

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("filemanager-search-{name}-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn matches_names_filters_and_content() {
        let root = std::env::temp_dir().join(format!("filemanager-search-{}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join("Report.txt"), "Needle here").unwrap();
        fs::write(root.join("sub/report.log"), vec![b'x'; 2048]).unwrap();
        fs::write(root.join("sub/binary.txt"), b"needle\0").unwrap();
        fs::write(root.join(".hidden/report.txt"), "").unwrap();

        assert_eq!(
            search(&root, "report", false),
            ["Report.txt", "sub/report.log"]
        );
        assert_eq!(search(&root, "*.log", false), ["sub/report.log"]);
        assert_eq!(search(&root, "re:^rep.*txt$", false), ["Report.txt"]);
        assert_eq!(
            search(&root, "ext:log size:>1kb", false),
            ["sub/report.log"]
        );
        assert_eq!(
            search(&root, "size:<1kb report days:1", false),
            ["Report.txt"]
        );
        assert_eq!(search(&root, "content:needle", false), ["Report.txt"]);
        assert_eq!(search(&root, "report.txt", true).len(), 2);

        let cancelled = Arc::new(AtomicBool::new(true));
        run_with_tags(
            &root,
            &Query::parse("r").unwrap(),
            limits(true),
            &cancelled,
            &no_tags,
            |_| panic!("cancelled searches report nothing"),
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bad_queries_are_explained() {
        for text in [
            "",
            "re:(",
            "size:>big",
            "days:x",
            "after:2026-13-01",
            "before:yesterday",
            "date:2026-01-01",
            "tag:",
            "\"open phrase",
        ] {
            assert!(Query::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn quoted_phrases_keep_their_spaces_and_glob_characters() {
        let root = temp_root("quotes");
        fs::write(root.join("my report.txt"), "").unwrap();
        fs::write(root.join("my-report.txt"), "").unwrap();
        fs::write(root.join("main.rs"), "").unwrap();

        assert_eq!(search(&root, "\"my report\"", false), ["my report.txt"]);
        // The glob is taken as text, so it matches no name here.
        assert!(search(&root, "\"*.rs\"", false).is_empty());
        assert_eq!(search(&root, "\"main.rs\"", false), ["main.rs"]);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn date_words_use_local_days() {
        let root = temp_root("dates");
        let file = root.join("letter.txt");
        fs::write(&file, "").unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(local("2020-03-15", 12))
            .unwrap();

        assert_eq!(search(&root, "after:2020-03-01", false), ["letter.txt"]);
        assert_eq!(search(&root, "after:2020-03-15", false), ["letter.txt"]);
        assert!(search(&root, "after:2020-03-16", false).is_empty());
        assert!(search(&root, "before:2020-03-15", false).is_empty());
        assert_eq!(search(&root, "before:2020-03-16", false), ["letter.txt"]);
        assert_eq!(
            search(&root, "date:2020-03-15..2020-03-15", false),
            ["letter.txt"]
        );
        assert_eq!(search(&root, "date:2020-03-01..", false), ["letter.txt"]);
        assert!(search(&root, "date:..2020-03-14", false).is_empty());
        assert_eq!(
            search(&root, "after:2020-03-01 before:2020-04-01 letter", false),
            ["letter.txt"]
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn tag_words_ask_the_lookup() {
        let root = temp_root("tags");
        fs::write(root.join("a.txt"), "").unwrap();
        fs::write(root.join("b.txt"), "").unwrap();
        let lookup = |path: &Path, tag: &str| {
            tag == "work" && path.file_name().is_some_and(|n| n == "a.txt")
        };

        assert_eq!(search_with(&root, "tag:work", false, &lookup), ["a.txt"]);
        assert!(search_with(&root, "tag:home", false, &lookup).is_empty());
        assert!(search(&root, "tag:work", false).is_empty());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn quoted_prefixes_are_plain_text() {
        let root = temp_root("literal");
        fs::write(root.join("re-x.txt"), "").unwrap();
        fs::write(root.join("x.log"), "").unwrap();
        // A quoted "re:x" is a phrase, not a regular expression or a prefix.
        assert!(search(&root, "\"re:x\"", false).is_empty());
        assert_eq!(search(&root, "\"-x.t\"", false), ["re-x.txt"]);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn split_words_keeps_quoted_spaces() {
        assert_eq!(split_words("a \"b c\" d").unwrap(), ["a", "\"b c\"", "d"]);
        assert_eq!(split_words("  x  ").unwrap(), ["x"]);
        assert!(split_words("\"open").is_err());
        assert!(
            Query::parse("tag:\"\"").is_err(),
            "an empty quoted tag is refused"
        );
    }

    #[test]
    fn quoted_tags_and_phrases_combine() {
        let root = temp_root("quoted-tags");
        fs::write(root.join("my plan.txt"), "").unwrap();
        fs::write(root.join("other.txt"), "").unwrap();
        let lookup = |path: &Path, tag: &str| {
            tag == "to do" && path.file_name().is_some_and(|n| n == "my plan.txt")
        };

        assert_eq!(
            search_with(&root, "tag:\"to do\" \"my plan\"", false, &lookup),
            ["my plan.txt"]
        );
        assert!(search_with(&root, "tag:\"to do\" other", false, &lookup).is_empty());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn saved_searches_add_rename_remove_and_round_trip() {
        let mut saved = SavedSearches::default();
        saved.add("Logs", "ext:log size:>1kb").unwrap();
        saved.add("Work", "tag:work").unwrap();

        assert!(saved.add("logs", "ext:txt").is_err(), "names are unique");
        assert!(saved.add("  ", "ext:txt").is_err());
        assert!(saved.add("Broken", "re:(").is_err(), "queries are checked");

        saved.rename("Work", "Office").unwrap();
        assert!(saved.find("work").is_none());
        assert_eq!(saved.find("office").unwrap().text, "tag:work");
        assert!(saved.rename("Office", "logs").is_err());
        saved.rename("logs", "LOGS").unwrap();
        assert!(saved.rename("missing", "x").is_err());

        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedSearches = serde_json::from_str(&json).unwrap();
        assert_eq!(back, saved);
        assert_eq!(back.items().len(), 2);

        saved.remove("office").unwrap();
        assert!(saved.remove("office").is_err());
        assert_eq!(saved.items().len(), 1);
    }
}
