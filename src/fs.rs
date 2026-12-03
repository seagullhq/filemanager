//! File system access, independent from the UI.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

/// The order of the parts of a date.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum DateStyle {
    #[default]
    Iso,
    DayFirst,
    MonthFirst,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_hidden: bool,
    /// A protected file of the operating system.
    pub is_system: bool,
    pub is_link: bool,
    /// A link whose target cannot be reached.
    pub is_broken: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Size,
    Type,
    Created,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum NameOrder {
    /// Numbers inside names are compared by value: "2" before "10".
    #[default]
    Natural,
    IgnoreCase,
    CaseSensitive,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum SizeUnits {
    /// Steps of 1024.
    #[default]
    Binary,
    /// Steps of 1000.
    Decimal,
    Bytes,
}

#[derive(Clone, Copy, Debug)]
pub struct SortOptions {
    pub key: SortKey,
    pub ascending: bool,
    pub folders_first: bool,
    pub names: NameOrder,
}

/// Lists a directory. Entries whose metadata cannot be read are skipped.
pub fn read_dir(path: &Path) -> anyhow::Result<Vec<Entry>> {
    let entries = std::fs::read_dir(path)?
        .filter_map(Result::ok)
        .filter_map(|item| {
            let path = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            let link = item.metadata().ok()?;
            let is_hidden = is_hidden(&name, &link);
            let is_link = link.is_symlink();
            let is_system = is_system(&link);
            // Follow links so that a link to a folder can be opened as a folder.
            let target = is_link.then(|| std::fs::metadata(&path));
            let is_broken = matches!(target, Some(Err(_)));
            let metadata = target.and_then(Result::ok).unwrap_or(link);
            Some(Entry {
                name,
                is_dir: metadata.is_dir(),
                is_hidden,
                is_system,
                is_link,
                is_broken,
                size: metadata.len(),
                modified: metadata.modified().ok(),
                created: metadata.created().ok(),
                path,
            })
        })
        .collect();
    Ok(entries)
}

#[cfg(windows)]
pub fn is_hidden(name: &str, metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    name.starts_with('.') || metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
pub fn is_hidden(name: &str, _: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
pub fn is_system(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    metadata.file_attributes() & FILE_ATTRIBUTE_SYSTEM != 0
}

#[cfg(not(windows))]
pub fn is_system(_: &std::fs::Metadata) -> bool {
    false
}

/// The "Type" column.
pub fn kind_label(entry: &Entry) -> String {
    if entry.is_dir {
        return "Folder".into();
    }
    match entry.path.extension() {
        Some(extension) => format!("{} file", extension.to_string_lossy().to_uppercase()),
        None => "File".into(),
    }
}

/// The name as listed, optionally without the extension of a file.
pub fn display_name(entry: &Entry, show_extensions: bool) -> &str {
    if show_extensions || entry.is_dir {
        return &entry.name;
    }
    match entry.path.extension() {
        Some(extension) => entry
            .name
            .len()
            .checked_sub(extension.len() + 1)
            .and_then(|end| entry.name.get(..end))
            .unwrap_or(&entry.name),
        None => &entry.name,
    }
}

/// Splits off the leading run of digits or of other characters.
fn next_run(text: &str) -> (&str, bool, &str) {
    let digits = text.starts_with(|c: char| c.is_ascii_digit());
    let end = text
        .find(|c: char| c.is_ascii_digit() != digits)
        .unwrap_or(text.len());
    (&text[..end], digits, &text[end..])
}

fn natural(mut a: &str, mut b: &str) -> Ordering {
    while !a.is_empty() && !b.is_empty() {
        let (run_a, digits_a, rest_a) = next_run(a);
        let (run_b, digits_b, rest_b) = next_run(b);
        let order = if digits_a && digits_b {
            let (x, y) = (run_a.trim_start_matches('0'), run_b.trim_start_matches('0'));
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            // Compare only the common length, so that runs of different kinds line up.
            run_a.cmp(run_b)
        };
        if order != Ordering::Equal {
            return order;
        }
        (a, b) = (rest_a, rest_b);
    }
    a.len().cmp(&b.len())
}

fn compare_names(a: &str, b: &str, order: NameOrder) -> Ordering {
    match order {
        NameOrder::Natural => natural(&a.to_lowercase(), &b.to_lowercase()),
        NameOrder::IgnoreCase => a.to_lowercase().cmp(&b.to_lowercase()),
        NameOrder::CaseSensitive => a.cmp(b),
    }
}

/// With `folders_first`, `ascending` applies within folders and within files.
pub fn sort(entries: &mut [Entry], options: SortOptions) {
    entries.sort_by(|a, b| {
        let groups = if options.folders_first {
            b.is_dir.cmp(&a.is_dir)
        } else {
            Ordering::Equal
        };
        groups.then_with(|| {
            let by_name = || compare_names(&a.name, &b.name, options.names);
            let order = match options.key {
                SortKey::Name => by_name(),
                SortKey::Modified => a.modified.cmp(&b.modified).then_with(by_name),
                SortKey::Created => a.created.cmp(&b.created).then_with(by_name),
                SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
                SortKey::Type => kind_label(a).cmp(&kind_label(b)).then_with(by_name),
            };
            if options.ascending {
                order
            } else {
                order.reverse()
            }
        })
    });
}

pub fn format_size(bytes: u64, units: SizeUnits) -> String {
    let step = match units {
        SizeUnits::Binary => 1024.,
        SizeUnits::Decimal => 1000.,
        SizeUnits::Bytes => return format!("{bytes} B"),
    };
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= step && unit < UNITS.len() - 1 {
        value /= step;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// "5 minutes ago" for the last week, if `relative`; the date and time otherwise.
pub fn format_date(time: SystemTime, relative: bool, style: DateStyle) -> String {
    let ago = SystemTime::now()
        .duration_since(time)
        .ok()
        .map(|age| age.as_secs());
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match ago {
        Some(0..60) if relative => "just now".into(),
        Some(s @ 60..3600) if relative => plural(s / 60, "minute"),
        Some(s @ 3600..86_400) if relative => plural(s / 3600, "hour"),
        Some(s @ 86_400..604_800) if relative => plural(s / 86_400, "day"),
        _ => format_time(time, style),
    }
}

pub fn format_time(time: SystemTime, style: DateStyle) -> String {
    let pattern = match style {
        DateStyle::Iso => "%Y-%m-%d %H:%M",
        DateStyle::DayFirst => "%d/%m/%Y %H:%M",
        DateStyle::MonthFirst => "%m/%d/%Y %I:%M %p",
    };
    jiff::Timestamp::try_from(time)
        .map(|stamp| {
            stamp
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime(pattern)
                .to_string()
        })
        .unwrap_or_default()
}

/// The start page is not a folder; the empty path stands for it. Nothing may be
/// created in it or moved into it, because it would resolve to the folder the
/// application was started from.
pub fn is_home_page(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub name: Option<String>,
    /// Bytes.
    pub total: u64,
    /// Bytes that the user can still fill.
    pub free: u64,
}

/// Can be slow, or never answer: call this off the UI thread.
#[cfg(windows)]
pub fn drive_info(root: &Path) -> Option<DriveInfo> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW};

    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: the path is null terminated and the other pointers are valid for
    // the call or null, which it allows.
    let answered =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    if answered == 0 {
        return None;
    }
    let mut label = [0u16; 261];
    // SAFETY: as above, and the buffer is as long as stated.
    let labelled = unsafe {
        GetVolumeInformationW(
            wide.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    let length = label.iter().position(|&unit| unit == 0).unwrap_or(0);
    let name = (labelled != 0 && length > 0).then(|| String::from_utf16_lossy(&label[..length]));
    Some(DriveInfo { name, total, free })
}

/// Can be slow, or never answer: call this off the UI thread.
#[cfg(unix)]
pub fn drive_info(root: &Path) -> Option<DriveInfo> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    // SAFETY: zero is a valid value for every field, the path is null terminated
    // and the structure outlives the call.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    // The widths of the fields differ between systems.
    #[allow(clippy::unnecessary_cast)]
    let (block, blocks, free) = (
        stats.f_frsize as u64,
        stats.f_blocks as u64,
        stats.f_bavail as u64,
    );
    Some(DriveInfo {
        name: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        total: blocks.saturating_mul(block),
        free: free.saturating_mul(block),
    })
}

/// Well known user folders that exist on this machine.
pub fn user_places() -> Vec<(&'static str, PathBuf)> {
    let places: Vec<_> = [
        ("User folder", dirs::home_dir()),
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Music", dirs::audio_dir()),
        ("Videos", dirs::video_dir()),
    ]
    .into_iter()
    .filter_map(|(label, path)| Some((label, path?)))
    .collect();
    let folders = places.iter().map(|(_, path)| path.clone()).collect();
    let kept = existing_folders(folders, STARTUP_WAIT);
    places
        .into_iter()
        .filter(|(_, path)| kept.contains(path))
        .collect()
}

/// Asks only which letters are taken. Looking into each drive would stall on an
/// unreachable network drive.
#[cfg(windows)]
pub fn drives() -> Vec<PathBuf> {
    // SAFETY: the call has no arguments.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .map(|(_, letter)| PathBuf::from(format!("{letter}:\\")))
        .collect()
}

/// The root and the mounted volumes.
#[cfg(target_os = "macos")]
pub fn drives() -> Vec<PathBuf> {
    // Listing the names does not look into the volumes.
    let mut volumes: Vec<_> = std::fs::read_dir("/Volumes")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        // The start disk appears there as a link to the root.
        .filter(|item| item.file_type().is_ok_and(|kind| !kind.is_symlink()))
        .map(|item| item.path())
        .collect();
    volumes.sort();
    volumes.insert(0, PathBuf::from("/"));
    volumes
}

/// The root and the mounted volumes.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn drives() -> Vec<PathBuf> {
    // The table is read from memory: no drive is asked.
    let table = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut volumes = mounted_volumes(&table);
    volumes.insert(0, PathBuf::from("/"));
    volumes
}

/// The mount points in the folders meant for the user's volumes.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn mounted_volumes(table: &str) -> Vec<PathBuf> {
    let mut volumes: Vec<_> = table
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        // Spaces and the like are written as octal escapes.
        .map(|point| {
            point
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\134", "\\")
        })
        .filter(|point| {
            ["/media/", "/run/media/", "/mnt/"]
                .iter()
                .any(|parent| point.starts_with(parent))
        })
        .map(PathBuf::from)
        .collect();
    volumes.sort();
    volumes.dedup();
    volumes
}

/// Leaves out card and disc readers with nothing in them. Only those are looked
/// into, which can be slow: call this off the UI thread.
#[cfg(windows)]
pub fn ready_drives(mut drives: Vec<PathBuf>) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_CDROM: u32 = 5;
    drives.retain(|drive| {
        let wide: Vec<u16> = drive.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is a null terminated string that outlives the call.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        !matches!(kind, DRIVE_REMOVABLE | DRIVE_CDROM) || drive.exists()
    });
    drives
}

#[cfg(not(windows))]
pub fn ready_drives(drives: Vec<PathBuf>) -> Vec<PathBuf> {
    drives
}

/// How long the start may wait for a saved folder to answer.
pub const STARTUP_WAIT: Duration = Duration::from_millis(1500);

/// Drops the folders that answer within `wait` that they do not exist. Slow ones
/// are kept, to be loaded off the UI thread. All are asked at once, so their
/// delays do not add up.
pub fn existing_folders(folders: Vec<PathBuf>, wait: Duration) -> Vec<PathBuf> {
    let (sender, answers) = mpsc::channel();
    for (index, folder) in folders.iter().cloned().enumerate() {
        let sender = sender.clone();
        // A thread that never answers is left behind.
        std::thread::spawn(move || {
            let exists = is_home_page(&folder) || folder.is_dir();
            sender.send((index, exists)).ok()
        });
    }
    drop(sender);
    let deadline = Instant::now() + wait;
    let mut exists = vec![true; folders.len()];
    while let Ok((index, answer)) =
        answers.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        exists[index] = answer;
    }
    folders
        .into_iter()
        .zip(exists)
        .filter_map(|(folder, exists)| exists.then_some(folder))
        .collect()
}

/// The path and label of every folder from the root down to `path`.
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut crumbs: Vec<_> = path
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .map(|ancestor| {
            let label = ancestor.file_name().map_or_else(
                || ancestor.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            (label, ancestor.to_path_buf())
        })
        .collect();
    crumbs.reverse();
    crumbs
}

/// Folders that complete a partly typed path.
pub fn complete_path(text: &str, limit: usize) -> Vec<PathBuf> {
    let split = text.rfind(std::path::is_separator).map_or(0, |i| i + 1);
    let (parent, prefix) = text.split_at(split);
    if parent.is_empty() {
        return Vec::new();
    }
    let prefix = prefix.to_lowercase();
    let mut matches: Vec<_> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|item| {
            let name = item.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&prefix) && item.path().is_dir()
        })
        .map(|item| item.path())
        .collect();
    matches.sort();
    matches.truncate(limit);
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_are_read_from_the_mount_table() {
        let table = "proc /proc proc rw 0 0\n\
            /dev/sdb1 /run/media/ann/My\\040Disk vfat rw 0 0\n\
            /dev/sdc1 /mnt/data ext4 rw 0 0\n";
        assert_eq!(
            mounted_volumes(table),
            [
                PathBuf::from("/mnt/data"),
                PathBuf::from("/run/media/ann/My Disk")
            ]
        );
    }

    #[test]
    fn only_existing_folders_are_kept() {
        let here = std::env::temp_dir();
        let missing = here.join("filemanager-not-there");
        let kept = existing_folders(vec![missing, here.clone()], STARTUP_WAIT);
        assert_eq!(kept, [here]);
    }

    fn entry(name: &str, is_dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            is_hidden: false,
            is_system: false,
            is_link: false,
            is_broken: false,
            size,
            modified: None,
            created: None,
        }
    }

    fn options(key: SortKey, ascending: bool) -> SortOptions {
        SortOptions {
            key,
            ascending,
            folders_first: true,
            names: NameOrder::Natural,
        }
    }

    #[test]
    fn name_orders_and_mixed_folders() {
        let mut entries = vec![
            entry("file10", false, 0),
            entry("File2", false, 0),
            entry("z", true, 0),
        ];
        let names = |entries: &[Entry]| {
            let names: Vec<_> = entries.iter().map(|e| e.name.clone()).collect();
            names.join(" ")
        };
        let mut chosen = options(SortKey::Name, true);
        sort(&mut entries, chosen);
        assert_eq!(names(&entries), "z File2 file10");
        chosen.names = NameOrder::IgnoreCase;
        chosen.folders_first = false;
        sort(&mut entries, chosen);
        assert_eq!(names(&entries), "file10 File2 z");
        chosen.names = NameOrder::CaseSensitive;
        sort(&mut entries, chosen);
        assert_eq!(names(&entries), "File2 file10 z");
    }

    #[test]
    fn extensions_can_be_hidden() {
        let shown = |name: &str, dir| display_name(&entry(name, dir, 0), false).to_string();
        assert_eq!(shown("a.tar.gz", false), "a.tar");
        assert_eq!(shown(".gitignore", false), ".gitignore");
        assert_eq!(shown("v1.2", true), "v1.2");
    }

    #[test]
    fn folders_stay_first_when_descending() {
        let mut entries = vec![
            entry("a", false, 1),
            entry("b", false, 2),
            entry("z", true, 0),
        ];
        sort(&mut entries, options(SortKey::Size, false));
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["z", "b", "a"]);
    }

    #[test]
    fn breadcrumbs_run_from_the_root() {
        let path = std::env::temp_dir();
        let crumbs = breadcrumbs(&path);
        assert_eq!(crumbs.last().unwrap().1, path);
        assert!(crumbs[0].1.parent().is_none());
    }

    #[test]
    fn paths_are_completed_with_folders_only() {
        let root =
            std::env::temp_dir().join(format!("filemanager-complete-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Alpha")).unwrap();
        std::fs::create_dir_all(root.join("beta")).unwrap();
        std::fs::write(root.join("alps"), "").unwrap();
        let typed = format!("{}{}al", root.display(), std::path::MAIN_SEPARATOR);
        assert_eq!(complete_path(&typed, 8), [root.join("Alpha")]);
        assert!(complete_path("al", 8).is_empty());
        std::fs::remove_dir_all(root).ok();
    }

    /// Run with `cargo test --release large_folder -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing only"]
    fn large_folder_listing_time() {
        let root = std::env::temp_dir().join(format!("filemanager-large-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for number in 0..10_000 {
            std::fs::write(root.join(format!("file-{number}")), "").unwrap();
        }
        let started = std::time::Instant::now();
        let mut entries = read_dir(&root).unwrap();
        let listed = started.elapsed();
        sort(&mut entries, options(SortKey::Name, true));
        println!(
            "listed in {listed:?}, sorted in {:?}",
            started.elapsed() - listed
        );
        assert_eq!(entries.len(), 10_000);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(512, SizeUnits::Binary), "512 B");
        assert_eq!(format_size(1536, SizeUnits::Binary), "1.5 KB");
        assert_eq!(format_size(1500, SizeUnits::Decimal), "1.5 KB");
        assert_eq!(format_size(1536, SizeUnits::Bytes), "1536 B");
    }
}
