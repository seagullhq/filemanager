//! Browsing an archive: its entries are listed folder by folder, without
//! extracting anything. Links are left out of the listing, since extraction
//! refuses them.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use flate2::read::MultiGzDecoder;
use sevenz_rust2::{ArchiveReader, Password};
use unrar::Archive as RarArchive;
use zip::ZipArchive;

use super::archive::{ArchiveFormat, normalise, recognise};

/// One entry of an archive, with its full path inside the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// An item directly inside a folder of the archive. A folder can be implied
/// only because an entry lies deeper inside it; then it has size 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderItem {
    /// The name inside its folder.
    pub name: String,
    /// The full path inside the archive, which can be passed to `extract_selected`.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// All entries of an archive, in the order the archive lists them.
#[derive(Debug, Default)]
pub struct ArchiveListing {
    entries: Vec<ArchiveEntry>,
}

impl ArchiveListing {
    pub fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }

    /// The items directly in `folder`, where `""` is the top of the archive.
    /// Folders come first, then names in alphabetical order without case.
    pub fn folder(&self, folder: &str) -> Vec<FolderItem> {
        let folder = normalise(folder);
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let mut items: Vec<FolderItem> = Vec::new();
        for entry in &self.entries {
            let Some(rest) = entry.path.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            let (name, is_dir, size) = match rest.split_once('/') {
                Some((head, _)) => (head, true, 0),
                None => (rest, entry.is_dir, entry.size),
            };
            let path = format!("{prefix}{name}");
            match items.iter_mut().find(|item| item.name == name) {
                // An explicit folder entry and the implied one are the same folder.
                Some(item) => item.is_dir |= is_dir,
                None => items.push(FolderItem {
                    name: name.to_string(),
                    path,
                    is_dir,
                    size,
                }),
            }
        }
        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        items
    }
}

/// Reads the entry list of an archive. Zip, tar, tar.gz, 7z and RAR are known.
/// For 7z, zip and RAR only the headers are read; tar archives are read to the end.
pub fn list_archive(archive: &Path) -> Result<ArchiveListing> {
    let (format, _) = recognise(archive).context("This kind of archive is not supported")?;
    let entries = match format {
        ArchiveFormat::Zip => list_zip(File::open(archive)?)?,
        ArchiveFormat::Tar => list_tar(File::open(archive)?)?,
        ArchiveFormat::TarGz => list_tar(MultiGzDecoder::new(File::open(archive)?))?,
        ArchiveFormat::SevenZ => list_7z(File::open(archive)?)?,
        ArchiveFormat::Rar => list_rar(archive)?,
    };
    Ok(ArchiveListing { entries })
}

fn push_entry(entries: &mut Vec<ArchiveEntry>, name: &str, is_dir: bool, size: u64) {
    let path = normalise(name);
    if !path.is_empty() {
        entries.push(ArchiveEntry {
            path,
            is_dir,
            size: if is_dir { 0 } else { size },
        });
    }
}

fn list_zip(file: File) -> Result<Vec<ArchiveEntry>> {
    let mut zip = ZipArchive::new(file).context("Cannot read the archive")?;
    let mut entries = Vec::new();
    for index in 0..zip.len() {
        // The raw entry reads only its header, not the data.
        let entry = zip.by_index_raw(index)?;
        if entry.is_symlink() {
            continue;
        }
        let name = entry
            .name()
            .map(|name| name.into_owned())
            .unwrap_or_default();
        push_entry(&mut entries, &name, entry.is_dir(), entry.size());
    }
    Ok(entries)
}

fn list_tar(input: impl Read) -> Result<Vec<ArchiveEntry>> {
    let mut tar = tar::Archive::new(input);
    let mut entries = Vec::new();
    for entry in tar.entries().context("Cannot read the archive")? {
        let entry = entry.context("Cannot read the archive")?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        let name = entry.path()?.to_string_lossy().into_owned();
        push_entry(&mut entries, &name, kind.is_dir(), entry.size());
    }
    Ok(entries)
}

fn list_7z(file: File) -> Result<Vec<ArchiveEntry>> {
    let reader = ArchiveReader::new(file, Password::empty()).context("Cannot read the archive")?;
    let mut entries = Vec::new();
    for entry in &reader.archive().files {
        if entry.is_anti_item {
            continue;
        }
        push_entry(&mut entries, &entry.name, entry.is_directory, entry.size);
    }
    Ok(entries)
}

fn list_rar(archive: &Path) -> Result<Vec<ArchiveEntry>> {
    let open = RarArchive::new(archive)
        .open_for_listing()
        .map_err(|error| anyhow::anyhow!("Cannot read the archive: {error}"))?;
    let mut entries = Vec::new();
    for header in open {
        let header = header.map_err(|error| anyhow::anyhow!("Cannot read the archive: {error}"))?;
        push_entry(
            &mut entries,
            &header.filename.to_string_lossy(),
            header.is_directory(),
            header.unpacked_size,
        );
    }
    Ok(entries)
}
