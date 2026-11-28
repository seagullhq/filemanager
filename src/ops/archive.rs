//! Archives. Zip, tar, tar.gz and 7z can be created. Zip, tar, tar.gz, 7z and
//! RAR can be extracted, either all at once or only the picked entries. RAR
//! can only be read: the unrar library cannot create archives. Every direction
//! creates a new item and never overwrites.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use sevenz_rust2::{ArchiveEntry as SevenEntry, ArchiveReader, ArchiveWriter, Password};
use unrar::Archive as RarArchive;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::control::Cancelled;
use super::{Control, exists, remove_tree, validate_name};

const CHUNK: usize = 256 * 1024;

/// The formats that can be created. Reading also knows the same names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    SevenZ,
    /// Read only: RAR archives are never created.
    Rar,
}

impl ArchiveFormat {
    /// The ending of a new archive file of this format.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::SevenZ => ".7z",
            Self::Rar => ".rar",
        }
    }
}

/// `stem` plus `extension` inside `directory`, numbered until the name is free.
fn free_name(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    (1..)
        .map(|number| match number {
            1 => directory.join(format!("{stem}{extension}")),
            n => directory.join(format!("{stem} ({n}){extension}")),
        })
        .find(|path| !exists(path))
        .expect("the range of numbers is unbounded")
}

fn pump(input: &mut impl Read, output: &mut impl Write, control: &Control) -> Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        control.checkpoint()?;
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..read])?;
        control.add_done(read as u64);
    }
}

/// Reads a file for a writer that pulls its data. Pause and cancel apply here,
/// and the bytes count as progress.
struct Counted<'a, R> {
    inner: R,
    control: &'a Control,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.control.checkpoint().map_err(io::Error::other)?;
        let read = self.inner.read(buffer)?;
        self.control.add_done(read as u64);
        Ok(read)
    }
}

/// The error of a failed write. After a cancel the error is `Cancelled`, not
/// the I/O error the cancel caused.
fn write_error(error: impl std::fmt::Display, control: &Control) -> anyhow::Error {
    if control.is_cancelled() {
        Cancelled.into()
    } else {
        anyhow::anyhow!("Cannot write the archive: {error}")
    }
}

/// Creates a zip in `directory` holding the sources. Links are rejected.
pub fn compress(sources: &[PathBuf], directory: &Path, control: &Control) -> Result<PathBuf> {
    compress_as(sources, directory, ArchiveFormat::Zip, control)
}

/// Creates an archive of the given format in `directory` holding the sources.
/// Links are rejected. The archive is removed if writing fails.
pub fn compress_as(
    sources: &[PathBuf],
    directory: &Path,
    format: ArchiveFormat,
    control: &Control,
) -> Result<PathBuf> {
    if format == ArchiveFormat::Rar {
        bail!("RAR archives cannot be created");
    }
    let stem = match sources {
        [] => bail!("Nothing to compress"),
        [one] => one.file_stem(),
        _ => directory.file_name(),
    }
    .map_or("Archive".into(), |name| name.to_string_lossy().into_owned());

    // List everything first: the archive may be created inside a source folder.
    let mut items = Vec::new();
    for source in sources {
        let base = source.parent().context("A drive cannot be compressed")?;
        for item in WalkDir::new(source).follow_root_links(false) {
            control.checkpoint()?;
            let item = item?;
            if item.file_type().is_symlink() {
                bail!("Links cannot be compressed: {}", item.path().display());
            }
            if item.file_type().is_file() {
                control.add_total(item.metadata()?.len());
            }
            let name = item
                .path()
                .strip_prefix(base)?
                .to_str()
                .context("A name is not valid Unicode")?
                .replace('\\', "/");
            items.push((item.into_path(), name));
        }
    }

    let target = free_name(directory, &stem, format.extension());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)?;
    let written = match format {
        ArchiveFormat::Zip => write_zip(file, &items, control),
        ArchiveFormat::Tar => write_tar(file, &items, control),
        ArchiveFormat::TarGz => write_tar_gz(file, &items, control),
        ArchiveFormat::SevenZ => write_7z(file, &items, control),
        ArchiveFormat::Rar => bail!("RAR archives cannot be created"),
    };
    written.inspect_err(|_| {
        fs::remove_file(&target).ok();
    })?;
    Ok(target)
}

/// Creates an archive of `format` inside the existing folder `destination`,
/// holding the sources. The file name comes from the sources and is numbered
/// if taken. Nothing is written if `destination` is not a folder.
#[allow(dead_code)]
pub fn create_archive(
    sources: &[PathBuf],
    destination: &Path,
    format: ArchiveFormat,
) -> Result<()> {
    if !destination.is_dir() {
        bail!("The destination is not a folder: {}", destination.display());
    }
    compress_as(sources, destination, format, &Control::default())?;
    Ok(())
}

fn write_zip(file: File, items: &[(PathBuf, String)], control: &Control) -> Result<()> {
    let mut zip = ZipWriter::new(file);
    for (path, name) in items {
        control.checkpoint()?;
        if path.is_dir() {
            zip.add_directory(name.as_str(), SimpleFileOptions::default())?;
        } else {
            let large = path.metadata()?.len() >= u32::MAX as u64;
            zip.start_file(
                name.as_str(),
                SimpleFileOptions::default().large_file(large),
            )?;
            pump(&mut File::open(path)?, &mut zip, control)?;
        }
    }
    zip.finish()?;
    Ok(())
}

/// Adds every item to a tar stream. Folders get no data; files are read in chunks.
fn tar_items<W: Write>(
    builder: &mut tar::Builder<W>,
    items: &[(PathBuf, String)],
    control: &Control,
) -> Result<()> {
    for (path, name) in items {
        control.checkpoint()?;
        let metadata = fs::metadata(path)?;
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&metadata);
        let added = if metadata.is_dir() {
            builder.append_data(&mut header, name, io::empty())
        } else {
            let input = Counted {
                inner: File::open(path)?,
                control,
            };
            builder.append_data(&mut header, name, input)
        };
        added.map_err(|error| write_error(error, control))?;
    }
    Ok(())
}

fn write_tar(file: File, items: &[(PathBuf, String)], control: &Control) -> Result<()> {
    let mut builder = tar::Builder::new(file);
    tar_items(&mut builder, items, control)?;
    builder
        .finish()
        .map_err(|error| write_error(error, control))?;
    Ok(())
}

fn write_tar_gz(file: File, items: &[(PathBuf, String)], control: &Control) -> Result<()> {
    let mut builder = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    tar_items(&mut builder, items, control)?;
    builder
        .finish()
        .map_err(|error| write_error(error, control))?;
    // Writing the gzip trailer completes the file.
    builder
        .into_inner()
        .map_err(|error| write_error(error, control))?
        .finish()
        .map_err(|error| write_error(error, control))?;
    Ok(())
}

fn write_7z(file: File, items: &[(PathBuf, String)], control: &Control) -> Result<()> {
    let mut writer = ArchiveWriter::new(file).map_err(|error| write_error(error, control))?;
    for (path, name) in items {
        control.checkpoint()?;
        if path.is_dir() {
            writer
                .push_archive_entry(SevenEntry::new_directory(name), None::<io::Empty>)
                .map_err(|error| write_error(error, control))?;
        } else {
            let entry = SevenEntry::from_path(path, name.clone());
            let input = Counted {
                inner: File::open(path)?,
                control,
            };
            writer
                .push_archive_entry(entry, Some(input))
                .map_err(|error| write_error(error, control))?;
        }
    }
    writer
        .finish()
        .map_err(|error| write_error(error, control))?;
    Ok(())
}

/// The format and the name without its extension.
pub(super) fn recognise(path: &Path) -> Option<(ArchiveFormat, String)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let lower = name.to_ascii_lowercase();
    [
        (".zip", ArchiveFormat::Zip),
        (".tar", ArchiveFormat::Tar),
        (".tar.gz", ArchiveFormat::TarGz),
        (".tgz", ArchiveFormat::TarGz),
        (".7z", ArchiveFormat::SevenZ),
        (".rar", ArchiveFormat::Rar),
    ]
    .into_iter()
    .find_map(|(extension, format)| {
        // The extension is ASCII, so the cut falls between characters.
        lower
            .ends_with(extension)
            .then(|| (format, name[..name.len() - extension.len()].to_string()))
    })
}

/// Whether `extract` knows the file, judging by its name.
pub fn is_archive(path: &Path) -> bool {
    recognise(path).is_some()
}

/// Entry names with `/` as separator, without a leading `./` or a trailing `/`.
pub(super) fn normalise(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string()
}

/// Whether an entry is picked. With no selection every entry is. A picked
/// folder brings in everything inside it.
pub(super) fn picked(selection: Option<&[String]>, name: &str) -> bool {
    selection.is_none_or(|list| {
        list.iter().any(|item| {
            name == item.as_str()
                || name
                    .strip_prefix(item.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    })
}

/// Extracts an archive into a new folder inside `directory`.
pub fn extract(archive: &Path, directory: &Path, control: &Control) -> Result<PathBuf> {
    extract_into(archive, directory, None, control)
}

/// Extracts only the picked entries into a new folder inside `directory`.
/// Each name is a path inside the archive, such as `docs` or `docs/a.txt`.
/// A picked folder brings in everything inside it. The folder is removed if
/// extraction fails or nothing matches.
#[allow(dead_code)]
pub fn extract_selected(
    archive: &Path,
    directory: &Path,
    picked_names: &[String],
    control: &Control,
) -> Result<PathBuf> {
    let selection: Vec<String> = picked_names
        .iter()
        .map(|name| normalise(name))
        .filter(|name| !name.is_empty())
        .collect();
    if selection.is_empty() {
        bail!("Select something to extract");
    }
    extract_into(archive, directory, Some(&selection), control)
}

fn extract_into(
    archive: &Path,
    directory: &Path,
    selection: Option<&[String]>,
    control: &Control,
) -> Result<PathBuf> {
    let (format, stem) = recognise(archive).context("This kind of archive is not supported")?;
    let stem = if stem.is_empty() { "Archive" } else { &stem };
    let target = free_name(directory, stem, "");
    fs::create_dir(&target)?;
    let written = match format {
        ArchiveFormat::Zip => extract_zip(File::open(archive)?, &target, selection, control),
        ArchiveFormat::Tar => extract_tar(File::open(archive)?, &target, selection, control),
        ArchiveFormat::TarGz => extract_tar(
            MultiGzDecoder::new(File::open(archive)?),
            &target,
            selection,
            control,
        ),
        ArchiveFormat::SevenZ => extract_7z(File::open(archive)?, &target, selection, control),
        ArchiveFormat::Rar => extract_rar(archive, &target, selection, control),
    }
    .and_then(|count| {
        if selection.is_some() && count == 0 {
            bail!("Nothing in the archive matches the selection");
        }
        Ok(())
    });
    // The folder was created above, so removing it discards only the partial result.
    if let Err(error) = written {
        remove_tree(&target, &Control::default()).ok();
        return Err(error);
    }
    Ok(target)
}

/// Where an entry goes. Refuses names that would land outside the target folder
/// or that the system treats specially.
fn inside(target: &Path, name: &Path) -> Result<PathBuf> {
    let unsafe_name = || format!("Unsafe path in the archive: {}", name.display());
    let mut path = target.to_path_buf();
    for part in name.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => {
                let part = part.to_str().with_context(unsafe_name)?;
                validate_name(part).with_context(unsafe_name)?;
                path.push(part);
            }
            _ => bail!(unsafe_name()),
        }
    }
    Ok(path)
}

/// Writes one file of an archive, which must not exist yet.
fn write_file(path: &Path, size: u64, input: &mut impl Read, control: &Control) -> Result<()> {
    fs::create_dir_all(path.parent().context("Invalid path")?)?;
    control.add_total(size);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error: io::Error| anyhow::anyhow!("Cannot create {}: {error}", path.display()))?;
    pump(input, &mut output, control)
}

/// Extracts the picked entries of a RAR file. The unrar library writes each file
/// to the exact path given, so the path is checked and must not exist yet.
fn extract_rar(
    archive: &Path,
    target: &Path,
    selection: Option<&[String]>,
    control: &Control,
) -> Result<usize> {
    let rar_error =
        |error: unrar::error::UnrarError| anyhow::anyhow!("Cannot read the archive: {error}");
    let mut open = RarArchive::new(archive)
        .open_for_processing()
        .map_err(rar_error)?;
    let mut count = 0;
    loop {
        control.checkpoint()?;
        let Some(entry) = open.read_header().map_err(rar_error)? else {
            break;
        };
        let header = entry.entry();
        let name = header.filename.clone();
        let size = header.unpacked_size;
        let is_dir = header.is_directory();
        if !picked(selection, &normalise(&name.to_string_lossy())) {
            open = entry.skip().map_err(rar_error)?;
            continue;
        }
        let path = inside(target, &name)?;
        if is_dir {
            fs::create_dir_all(&path)?;
            open = entry.skip().map_err(rar_error)?;
        } else {
            if exists(&path) {
                bail!("Cannot create {}: it already exists", path.display());
            }
            fs::create_dir_all(path.parent().context("Invalid path")?)?;
            control.add_total(size);
            open = entry.extract_to(&path).map_err(rar_error)?;
            control.add_done(size);
        }
        count += 1;
    }
    Ok(count)
}

/// Each function returns how many entries it extracted.
fn extract_zip(
    file: File,
    target: &Path,
    selection: Option<&[String]>,
    control: &Control,
) -> Result<usize> {
    let mut zip = ZipArchive::new(file).context("Cannot read the archive")?;
    let mut count = 0;
    for index in 0..zip.len() {
        control.checkpoint()?;
        let mut entry = zip.by_index(index)?;
        let name = entry
            .name()
            .map(|name| name.into_owned())
            .unwrap_or_default();
        // Rejects names that would land outside the target folder.
        let relative = entry
            .enclosed_name()
            .with_context(|| format!("Unsafe path in the archive: {}", name))?;
        if entry.is_symlink() {
            bail!("Links in archives are not supported: {name}");
        }
        if !picked(selection, &normalise(&relative.to_string_lossy())) {
            continue;
        }
        let path = inside(target, &relative)?;
        if entry.is_dir() {
            fs::create_dir_all(path)?;
        } else {
            write_file(&path, entry.size(), &mut entry, control)?;
        }
        count += 1;
    }
    Ok(count)
}

fn extract_tar(
    input: impl Read,
    target: &Path,
    selection: Option<&[String]>,
    control: &Control,
) -> Result<usize> {
    let mut tar = tar::Archive::new(input);
    let mut count = 0;
    for entry in tar.entries().context("Cannot read the archive")? {
        control.checkpoint()?;
        let mut entry = entry.context("Cannot read the archive")?;
        let kind = entry.header().entry_type();
        // Notes about the archive itself, as written by Git.
        if kind.is_pax_global_extensions() {
            continue;
        }
        let name = entry.path()?.into_owned();
        if !picked(selection, &normalise(&name.to_string_lossy())) {
            continue;
        }
        let path = inside(target, &name)?;
        if kind.is_dir() {
            fs::create_dir_all(path)?;
        } else if kind.is_file() {
            let size = entry.size();
            write_file(&path, size, &mut entry, control)?;
        } else {
            bail!(
                "Links and special files in archives are not supported: {}",
                name.display()
            );
        }
        count += 1;
    }
    Ok(count)
}

fn extract_7z(
    file: File,
    target: &Path,
    selection: Option<&[String]>,
    control: &Control,
) -> Result<usize> {
    let mut reader =
        ArchiveReader::new(file, Password::empty()).context("Cannot read the archive")?;
    // The library has its own error type, so ours is carried around it.
    let mut failure = None;
    let mut count = 0;
    reader
        .for_each_entries(|entry, input| {
            let written = control.checkpoint().and_then(|()| {
                if entry.is_anti_item || !picked(selection, &normalise(&entry.name)) {
                    return Ok(());
                }
                let path = inside(target, Path::new(&entry.name))?;
                count += 1;
                if entry.is_directory {
                    fs::create_dir_all(path)?;
                    Ok(())
                } else {
                    write_file(&path, entry.size, &mut &mut *input, control)
                }
            });
            match written {
                Ok(()) => Ok(true),
                Err(error) => {
                    failure.get_or_insert(error);
                    Ok(false)
                }
            }
        })
        .map_err(|error| anyhow::anyhow!("Cannot read the archive: {error}"))
        .and_then(|()| failure.take().map_or(Ok(()), Err))
        // Our own error explains more than the one that followed from it.
        .map_err(|error| failure.take().unwrap_or(error))?;
    Ok(count)
}
