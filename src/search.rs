//! Recursive search that streams its results and can be cancelled.
//!
//! Query words are separated by spaces unless they are inside double quotes.
//! A quoted phrase matches names literally. Date words (`after:`, `before:`,
//! `date:A..B`) compare modification times in local time. Tag words (`tag:`)
//! are answered by a [`TagLookup`] that the caller provides.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use globset::{GlobBuilder, GlobMatcher};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::{WalkBuilder, WalkState};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::fs::Entry;

const BATCH: usize = 50;
/// Folders full of generated or tool files, skipped when `Limits::skip_common` is set.
pub(crate) const COMMON_FOLDERS: [&str; 5] = [
    ".git",
    "node_modules",
    "target",
    "$Recycle.Bin",
    "System Volume Information",
];
/// Caps for the text read out of one Office document, against zip bombs.
const MAX_ENTRY_BYTES: u64 = 16 << 20;
const MAX_DOCUMENT_BYTES: u64 = 64 << 20;
const SNIPPET_CHARS: usize = 200;

/// Where a search stops.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub results: usize,
    /// Larger files are not searched for text.
    pub content_bytes: u64,
    pub include_hidden: bool,
    pub include_system: bool,
    /// Skips `COMMON_FOLDERS`.
    pub skip_common: bool,
}

/// A match, with the first matching line when the query looks at content.
pub struct Hit {
    pub entry: Entry,
    /// Line number (from 1) and the trimmed line.
    pub snippet: Option<(u64, String)>,
}

/// One `content:` word. Every wanted term has to appear, no unwanted one may.
struct ContentTerm {
    /// Regular expression syntax; plain text is escaped.
    pattern: String,
    regex: Regex,
    unwanted: bool,
    /// Lower-case text of a plain (non-regex) term.
    literal: Option<String>,
}

/// What a query looks at besides the name and content, so items from an
/// index can be checked without touching the disk.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Windows file attributes; 0 elsewhere.
    pub attributes: u32,
}

impl Stat {
    pub fn from_metadata(metadata: &fs::Metadata) -> Self {
        #[cfg(windows)]
        let attributes = std::os::windows::fs::MetadataExt::file_attributes(metadata);
        #[cfg(not(windows))]
        let attributes = 0;
        Self {
            is_dir: metadata.is_dir(),
            is_link: metadata.is_symlink(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            attributes,
        }
    }
}

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

/// A search result entry built from a [`Stat`].
pub fn hit_entry(path: PathBuf, display_name: String, stat: &Stat) -> Entry {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Entry {
        name: display_name,
        is_dir: stat.is_dir,
        is_hidden: file_name.starts_with('.') || stat.attributes & FILE_ATTRIBUTE_HIDDEN != 0,
        is_system: stat.attributes & FILE_ATTRIBUTE_SYSTEM != 0,
        is_link: stat.is_link,
        is_broken: false,
        size: stat.size,
        modified: stat.modified,
        created: stat.created,
        path,
    }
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
    content: Vec<ContentTerm>,
    /// All content terms in one pattern, so a file is read once.
    matcher: Option<RegexMatcher>,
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
            } else if let Some((unwanted, content)) = raw
                .strip_prefix("-content:")
                .map(|c| (true, c))
                .or_else(|| raw.strip_prefix("content:").map(|c| (false, c)))
            {
                let content = unquote(content);
                let (pattern, literal) = match content.strip_prefix("re:") {
                    Some(pattern) => (pattern.to_string(), None),
                    None => (regex::escape(&content), Some(content.to_lowercase())),
                };
                let regex = RegexBuilder::new(&pattern).case_insensitive(true).build()?;
                query.content.push(ContentTerm {
                    pattern,
                    regex,
                    unwanted,
                    literal,
                });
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
        if !query.content.is_empty() {
            let pattern = query
                .content
                .iter()
                .map(|term| format!("(?:{})", term.pattern))
                .collect::<Vec<_>>()
                .join("|");
            query.matcher = Some(
                RegexMatcherBuilder::new()
                    .case_insensitive(true)
                    .build(&pattern)?,
            );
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
                && self.content.is_empty()
                && self.tags.is_empty())
    }

    /// True when any `content:` or `-content:` term exists.
    pub fn wants_content(&self) -> bool {
        !self.content.is_empty()
    }

    /// Wanted, non-regex content texts (lower case), for an index prefilter.
    pub fn literal_terms(&self) -> Vec<String> {
        self.content
            .iter()
            .filter(|t| !t.unwanted)
            .filter_map(|t| t.literal.clone())
            .collect()
    }

    /// Lower-case texts every matching name contains, for an index prefilter:
    /// plain name words and `.ext` of `ext:`.
    pub fn name_terms(&self) -> Vec<String> {
        self.names
            .iter()
            .filter_map(|name| match name {
                Name::Contains(part) => Some(part.clone()),
                _ => None,
            })
            .chain(self.extension.as_ref().map(|e| format!(".{e}")))
            .collect()
    }

    /// Every condition except content.
    pub fn matches_stat(&self, path: &Path, name: &str, stat: &Stat, tags: &dyn TagLookup) -> bool {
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
            || !self.content.is_empty();
        let is_file = !stat.is_dir && !stat.is_link;
        names
            && (!wants_file || is_file)
            && self.extension.as_ref().is_none_or(|wanted| {
                path.extension()
                    .is_some_and(|e| e.to_string_lossy().to_lowercase() == *wanted)
            })
            && self.min_size.is_none_or(|size| stat.size > size)
            && self.max_size.is_none_or(|size| stat.size < size)
            && self.date_matches(stat.modified)
            && self.tags.iter().all(|tag| tags.has_tag(path, tag))
    }

    /// The content terms against text in memory, with the same rules and
    /// snippet as a file search: `None` when it does not match.
    pub fn matches_text(&self, text: &str) -> Option<Option<(u64, String)>> {
        let mut seen = vec![false; self.content.len()];
        let mut first = None;
        for (index, line) in text.lines().enumerate() {
            for (term, seen) in self.content.iter().zip(&mut seen) {
                if term.regex.is_match(line) {
                    *seen = true;
                    if !term.unwanted && first.is_none() {
                        let snippet: String = line.trim().chars().take(SNIPPET_CHARS).collect();
                        first = Some((index as u64 + 1, snippet));
                    }
                }
            }
        }
        let wanted = self
            .content
            .iter()
            .zip(&seen)
            .all(|(t, s)| t.unwanted != *s);
        wanted.then_some(first)
    }

    /// `None` when the item does not match; otherwise the first matching line, if any.
    fn matches(
        &self,
        path: &Path,
        name: &str,
        metadata: &fs::Metadata,
        content_limit: u64,
        tags: &dyn TagLookup,
        cancelled: &AtomicBool,
    ) -> Option<Option<(u64, String)>> {
        if !self.matches_stat(path, name, &Stat::from_metadata(metadata), tags) {
            return None;
        }
        // Last, because it reads the file.
        match &self.matcher {
            None => Some(None),
            Some(matcher) => find_content(
                path,
                metadata,
                &self.content,
                matcher,
                content_limit,
                cancelled,
            ),
        }
    }

    fn date_matches(&self, modified: Option<SystemTime>) -> bool {
        if self.modified_from.is_none() && self.modified_until.is_none() {
            return true;
        }
        let Some(modified) = modified else {
            return false;
        };
        self.modified_from.is_none_or(|from| modified >= from)
            && self.modified_until.is_none_or(|until| modified < until)
    }
}

/// Placeholders of cloud files (OneDrive and others): reading them would
/// download them, so their content is never searched.
#[cfg(windows)]
pub(crate) fn is_cloud_placeholder(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const OFFLINE: u32 = 0x0000_1000;
    metadata.file_attributes() & (RECALL_ON_DATA_ACCESS | RECALL_ON_OPEN | OFFLINE) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_cloud_placeholder(_: &fs::Metadata) -> bool {
    false
}

/// Opens for reading without locking other programs out of the file.
pub(crate) fn open_shared(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        options.share_mode(0x7);
    }
    options.open(path)
}

/// Stops reading a large file as soon as the search is cancelled.
struct Cancellable<'a, R> {
    inner: R,
    cancelled: &'a AtomicBool,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        self.inner.read(buf)
    }
}

/// Searches the text of a file for the content terms. Files with a byte order
/// mark are decoded (UTF-16 is common on Windows); other files are read as
/// UTF-8, and a zero byte marks them as binary.
fn find_content(
    path: &Path,
    metadata: &fs::Metadata,
    terms: &[ContentTerm],
    matcher: &RegexMatcher,
    limit: u64,
    cancelled: &AtomicBool,
) -> Option<Option<(u64, String)>> {
    if metadata.len() > limit || is_cloud_placeholder(metadata) {
        return None;
    }
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .line_number(true)
        .build();
    let mut seen = vec![false; terms.len()];
    let mut first = None;
    let any_unwanted = terms.iter().any(|t| t.unwanted);
    let sink = Lossy(|line_number, line: &str| {
        for (term, seen) in terms.iter().zip(&mut seen) {
            if term.regex.is_match(line) {
                *seen = true;
                if !term.unwanted && first.is_none() {
                    let text: String = line.trim().chars().take(SNIPPET_CHARS).collect();
                    first = Some((line_number, text));
                }
            }
        }
        let refused = terms.iter().zip(&seen).any(|(t, s)| t.unwanted && *s);
        let complete = !any_unwanted && seen.iter().all(|s| *s);
        Ok(!refused && !complete && !cancelled.load(Ordering::Relaxed))
    });
    let result = match office_text(path, cancelled) {
        Some(text) => searcher.search_slice(matcher, text?.as_bytes(), sink),
        None => {
            let file = open_shared(path).ok()?;
            let reader = Cancellable {
                inner: file.take(limit),
                cancelled,
            };
            searcher.search_reader(matcher, reader, sink)
        }
    };
    // ponytail: a binary file stops the search quietly, so `-content:` alone can
    // match it; check the first bytes for zeros if that ever matters.
    if result.is_err() || cancelled.load(Ordering::Relaxed) {
        return None;
    }
    let wanted = terms.iter().zip(&seen).all(|(t, s)| t.unwanted != *s);
    wanted.then_some(first)
}

/// The text of an Office or OpenDocument file, or `None` for other files.
/// `Some(None)` means the document could not be read.
pub(crate) fn office_text(path: &Path, cancelled: &AtomicBool) -> Option<Option<String>> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    let parts: fn(&str) -> bool = match extension.as_str() {
        "docx" | "docm" => |name| name == "word/document.xml",
        "xlsx" | "xlsm" => |name| name == "xl/sharedStrings.xml",
        "pptx" | "pptm" => |name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"),
        "odt" | "ods" | "odp" => |name| name == "content.xml",
        _ => return None,
    };
    Some(read_office(path, parts, cancelled))
}

fn read_office(path: &Path, parts: fn(&str) -> bool, cancelled: &AtomicBool) -> Option<String> {
    let mut archive = zip::ZipArchive::new(open_shared(path).ok()?).ok()?;
    let mut text = String::new();
    let mut total = 0;
    for index in 0..archive.len() {
        if cancelled.load(Ordering::Relaxed) || total >= MAX_DOCUMENT_BYTES {
            break;
        }
        let entry = archive.by_index(index).ok()?;
        if !entry.name().is_ok_and(|name| parts(&name)) {
            continue;
        }
        // Reads at most this much, whatever the entry claims about its size.
        let cap = MAX_ENTRY_BYTES.min(MAX_DOCUMENT_BYTES - total);
        let mut xml = String::new();
        entry.take(cap).read_to_string(&mut xml).ok()?;
        total += xml.len() as u64;
        text.push_str(&xml_text(&xml));
        text.push('\n');
    }
    Some(text)
}

/// Drops the markup of an Office XML part. Paragraphs end lines, so matches
/// have line numbers; words split across runs join up again.
fn xml_text(xml: &str) -> String {
    let mut text = String::with_capacity(xml.len() / 4);
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        if matches!(
            tag,
            "/w:p" | "/a:p" | "/si" | "/text:p" | "/text:h" | "w:tab/" | "w:br/"
        ) {
            text.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Runs the rest of the calling thread's work with low CPU and I/O priority.
#[cfg(windows)]
pub(crate) fn lower_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    };
    // SAFETY: the pseudo handle of the current thread is always valid.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

#[cfg(not(windows))]
pub(crate) fn lower_priority() {}

/// Walks `root` on several threads and passes the matches to `found` in
/// batches. Links are not followed and unreadable folders are skipped. `tags`
/// answers the `tag:` words.
pub fn run_with_tags(
    roots: &[PathBuf],
    query: &Query,
    limits: Limits,
    cancelled: &Arc<AtomicBool>,
    tags: &(dyn TagLookup + Sync),
    mut found: impl FnMut(Vec<Hit>),
) {
    let Some((first, others)) = roots.split_first() else {
        return;
    };
    let mut walker = WalkBuilder::new(first);
    for root in others {
        walker.add(root);
    }
    let walker = walker
        .standard_filters(false)
        .follow_links(false)
        // Few readers: the disk is the limit, and each holds a buffer.
        .threads(crate::index::WORKERS)
        .filter_entry(move |item| {
            let name = item.file_name().to_string_lossy();
            if limits.skip_common
                && item.file_type().is_some_and(|t| t.is_dir())
                && COMMON_FOLDERS.iter().any(|c| name.eq_ignore_ascii_case(c))
            {
                return false;
            }
            item.metadata().map_or(true, |m| {
                (limits.include_hidden || !crate::fs::is_hidden(&name, &m))
                    && (limits.include_system || !crate::fs::is_system(&m))
            })
        })
        .build_parallel();
    let (sender, hits) = sync_channel::<Hit>(256);
    let count = AtomicUsize::new(0);
    let (cancelled, count) = (&**cancelled, &count);
    // `move`, so the receiver is dropped (and blocked walkers stop) before the join.
    std::thread::scope(move |scope| {
        scope.spawn(move || {
            walker.run(|| {
                let sender = sender.clone();
                let mut lowered = false;
                Box::new(move |item| {
                    if !lowered {
                        lower_priority();
                        lowered = true;
                    }
                    if cancelled.load(Ordering::Relaxed)
                        || count.load(Ordering::Relaxed) >= limits.results
                    {
                        return WalkState::Quit;
                    }
                    let Ok(item) = item else {
                        return WalkState::Continue;
                    };
                    if item.depth() == 0 {
                        return WalkState::Continue;
                    }
                    let Ok(metadata) = item.metadata() else {
                        return WalkState::Continue;
                    };
                    let name = item.file_name().to_string_lossy();
                    let Some(snippet) = query.matches(
                        item.path(),
                        &name,
                        &metadata,
                        limits.content_bytes,
                        tags,
                        cancelled,
                    ) else {
                        return WalkState::Continue;
                    };
                    if count.fetch_add(1, Ordering::Relaxed) >= limits.results {
                        return WalkState::Quit;
                    }
                    let path = dunce::simplified(item.path()).to_path_buf();
                    let entry = Entry {
                        // Shows where the match is.
                        // Only the name; the path is in `path`.
                        name: name.to_string(),
                        is_dir: metadata.is_dir(),
                        is_hidden: crate::fs::is_hidden(&name, &metadata),
                        is_system: crate::fs::is_system(&metadata),
                        is_link: metadata.is_symlink(),
                        is_broken: false,
                        size: metadata.len(),
                        modified: metadata.modified().ok(),
                        created: metadata.created().ok(),
                        path,
                    };
                    match sender.send(Hit { entry, snippet }) {
                        Ok(()) => WalkState::Continue,
                        Err(_) => WalkState::Quit,
                    }
                })
            });
        });
        let mut batch = Vec::new();
        let mut last_sent = Instant::now();
        loop {
            let done = match hits.recv_timeout(Duration::from_millis(200)) {
                Ok(hit) => {
                    batch.push(hit);
                    false
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => true,
            };
            if cancelled.load(Ordering::Relaxed) {
                // Dropping the receiver stops the walkers.
                return;
            }
            let due =
                done || batch.len() >= BATCH || last_sent.elapsed() > Duration::from_millis(200);
            if due && !batch.is_empty() {
                found(std::mem::take(&mut batch));
                last_sent = Instant::now();
            }
            if done {
                return;
            }
        }
    });
}

#[cfg(test)]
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
            skip_common: true,
        }
    }

    /// A lookup for searches that use no tags.
    fn no_tags(_path: &Path, _tag: &str) -> bool {
        false
    }

    fn search(root: &Path, text: &str, hidden: bool) -> Vec<String> {
        search_with(root, text, hidden, &no_tags)
    }

    fn search_with(
        root: &Path,
        text: &str,
        hidden: bool,
        tags: &(dyn TagLookup + Sync),
    ) -> Vec<String> {
        let mut names = Vec::new();
        run_with_tags(
            &[root.to_path_buf()],
            &Query::parse(text).unwrap(),
            limits(hidden),
            &Arc::default(),
            tags,
            |batch| {
                names.extend(
                    batch
                        .into_iter()
                        .map(|hit| relative(&hit.entry.path, root).replace('\\', "/")),
                )
            },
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
            std::slice::from_ref(&root),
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
            "content:re:(",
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
    #[test]
    fn content_terms_combine_and_decode_utf16() {
        let root = temp_root("content");
        fs::write(root.join("both.txt"), "alpha\nbeta 42\n").unwrap();
        fs::write(root.join("alpha.txt"), "alpha only\n").unwrap();
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("hello wide".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(root.join("wide.txt"), utf16).unwrap();
        let utf16be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("big wide".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        fs::write(root.join("big.txt"), utf16be).unwrap();

        assert_eq!(
            search(&root, "content:alpha content:beta", false),
            ["both.txt"]
        );
        assert_eq!(
            search(&root, "content:alpha -content:beta", false),
            ["alpha.txt"]
        );
        assert_eq!(search(&root, "content:re:\\d+", false), ["both.txt"]);
        assert_eq!(search(&root, "content:\"hello wide\"", false), ["wide.txt"]);
        assert_eq!(search(&root, "content:BIG", false), ["big.txt"]);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn hits_carry_the_first_matching_line() {
        let root = temp_root("snippet");
        fs::write(root.join("a.txt"), "one\n  two needle  \nneedle again\n").unwrap();
        let mut hits = Vec::new();
        run_with_tags(
            std::slice::from_ref(&root),
            &Query::parse("content:needle").unwrap(),
            limits(false),
            &Arc::default(),
            &no_tags,
            |batch| hits.extend(batch),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, Some((2, "two needle".to_string())));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn common_folders_are_skipped_and_results_capped() {
        let root = temp_root("common");
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/x.js"), "").unwrap();
        for i in 0..10 {
            fs::write(root.join(format!("f{i}.js")), "").unwrap();
        }
        assert_eq!(search(&root, "*.js", false).len(), 10);
        let mut few = limits(false);
        few.results = 3;
        let mut count = 0;
        run_with_tags(
            std::slice::from_ref(&root),
            &Query::parse("*.js").unwrap(),
            few,
            &Arc::default(),
            &no_tags,
            |batch| count += batch.len(),
        );
        assert_eq!(count, 3);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn office_documents_are_searched() {
        use std::io::Write;
        let root = temp_root("office");
        let file = fs::File::create(root.join("letter.docx")).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<w:p><w:r><w:t>Hel</w:t></w:r><w:r><w:t>lo &amp; bye</w:t></w:r></w:p>")
            .unwrap();
        zip.finish().unwrap();
        assert_eq!(
            search(&root, "content:\"hello & bye\"", false),
            ["letter.docx"]
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn matches_text_follows_file_rules() {
        let query = Query::parse("content:needle -content:skip").unwrap();
        assert_eq!(
            query.matches_text("one\n   a Needle here  \nthree"),
            Some(Some((2, "a Needle here".to_string())))
        );
        assert_eq!(query.matches_text("needle\nskip"), None);
        assert_eq!(query.matches_text("nothing"), None);
        let query = Query::parse("-content:skip").unwrap();
        assert_eq!(query.matches_text("fine"), Some(None));
        let long = "x".repeat(SNIPPET_CHARS + 50);
        let query = Query::parse("content:x").unwrap();
        let (_, snippet) = query.matches_text(&long).unwrap().unwrap();
        assert_eq!(snippet.chars().count(), SNIPPET_CHARS);
    }

    #[test]
    fn literal_terms_skip_regex_and_unwanted() {
        let query =
            Query::parse("content:Hello content:re:wor.d -content:Bad content:\"Two Words\"")
                .unwrap();
        assert!(query.wants_content());
        assert_eq!(query.literal_terms(), vec!["hello", "two words"]);
        assert!(!Query::parse("name").unwrap().wants_content());
    }

    #[test]
    fn xml_text_keeps_words_and_lines() {
        assert_eq!(
            xml_text("<a:p><a:t>x&lt;y</a:t></a:p><a:p>z</a:p>"),
            "x<y\nz\n"
        );
    }
}
