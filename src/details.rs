//! What the details pane shows about one item. Everything here runs off the UI thread.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

/// How much is read for each line of a text preview.
const LINE_BYTES: u64 = 80;
/// Larger pictures are not decoded.
const IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    Text(String),
    Image(PathBuf),
    /// The start of a binary file as offsets, bytes and characters.
    Hex(String),
    None,
}

#[derive(Clone, Debug)]
pub struct Details {
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub read_only: bool,
    pub link_target: Option<PathBuf>,
    pub preview: Preview,
}

/// `lines` limits the length of a text preview.
pub fn read(path: &Path, lines: usize) -> Result<Details> {
    let own = path.symlink_metadata()?;
    let link_target = own.is_symlink().then(|| fs::read_link(path)).transpose()?;
    // A broken link still has details of its own.
    let metadata = fs::metadata(path).unwrap_or(own);
    let preview = if metadata.is_file() {
        preview(path, metadata.len(), lines).unwrap_or(Preview::None)
    } else {
        Preview::None
    };
    Ok(Details {
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
        accessed: metadata.accessed().ok(),
        read_only: metadata.permissions().readonly(),
        link_target,
        preview,
    })
}

fn preview(path: &Path, size: u64, limit: usize) -> Result<Preview> {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg"
    ) {
        return Ok(if size <= IMAGE_BYTES {
            Preview::Image(path.to_path_buf())
        } else {
            Preview::None
        });
    }
    let mut bytes = Vec::new();
    let wanted = LINE_BYTES * limit as u64;
    File::open(path)?.take(wanted).read_to_end(&mut bytes)?;
    // A zero byte marks a binary file.
    Ok(if bytes.contains(&0) {
        Preview::Hex(hex(&bytes[..bytes.len().min(256)]))
    } else {
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<_> = text.lines().take(limit).collect();
        Preview::Text(lines.join("\n"))
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .chunks(8)
        .enumerate()
        .map(|(row, chunk)| {
            let values: Vec<_> = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
            let text: String = chunk
                .iter()
                .map(|&byte| {
                    if byte.is_ascii_graphic() {
                        byte as char
                    } else {
                        '.'
                    }
                })
                .collect();
            format!("{:04x}  {:<23}  {text}", row * 8, values.join(" "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The total size and the number of files below a folder. Links are not
/// followed and unreadable parts are left out. `None` if cancelled.
pub fn folder_size(path: &Path, cancelled: &AtomicBool) -> Option<(u64, u64)> {
    let mut total = (0, 0);
    for item in WalkDir::new(path).into_iter().filter_map(Result::ok) {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        if item.file_type().is_file() {
            total.0 += item.metadata().map_or(0, |m| m.len());
            total.1 += 1;
        }
    }
    Some(total)
}

/// The SHA-256 of a file, in hexadecimal.
pub fn checksum(path: &Path, cancelled: &AtomicBool) -> Result<String> {
    if !fs::metadata(path)?.is_file() {
        bail!("Only files have a checksum");
    }
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        if cancelled.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_sizes_and_checksums() {
        let root = std::env::temp_dir().join(format!("filemanager-details-{}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        let text = root.join("a.txt");
        fs::write(&text, "abc").unwrap();
        fs::write(root.join("sub/b.bin"), [0u8, b'A']).unwrap();

        assert_eq!(
            read(&text, 50).unwrap().preview,
            Preview::Text("abc".into())
        );
        let Preview::Hex(dump) = read(&root.join("sub/b.bin"), 50).unwrap().preview else {
            panic!("binary files are shown as hex");
        };
        assert!(dump.starts_with("0000  00 41") && dump.ends_with(".A"));
        assert_eq!(folder_size(&root, &AtomicBool::new(false)), Some((5, 2)));
        assert_eq!(folder_size(&root, &AtomicBool::new(true)), None);
        assert_eq!(
            checksum(&text, &AtomicBool::new(false)).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(checksum(&root, &AtomicBool::new(false)).is_err());
        fs::remove_dir_all(root).ok();
    }
}
