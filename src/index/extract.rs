//! Text of one file for the index.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::search::{is_cloud_placeholder, office_text, open_shared};

/// Text of one file for the index: None for folders, binaries (NUL in non-BOM
/// data), files over `limit`, cloud placeholders, unreadable files.
pub fn document_text(
    path: &Path,
    metadata: &std::fs::Metadata,
    limit: u64,
    cancelled: &AtomicBool,
) -> Option<String> {
    if !metadata.is_file() || metadata.len() > limit || is_cloud_placeholder(metadata) {
        return None;
    }
    if cancelled.load(Ordering::Relaxed) {
        return None;
    }
    if let Some(text) = office_text(path, cancelled) {
        return text;
    }
    let mut bytes = Vec::new();
    open_shared(path)
        .ok()?
        .take(limit)
        .read_to_end(&mut bytes)
        .ok()?;
    decode(&bytes)
}

/// Decodes by BOM (UTF-8, UTF-16LE/BE), else lossy UTF-8; None for binary data.
fn decode(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(rest).into_owned());
    }
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = rest.as_chunks::<2>().0.iter().map(|&c| unit(c));
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(utf16(rest, u16::from_le_bytes));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(utf16(rest, u16::from_be_bytes));
    }
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, bom: [u8; 2], unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        let mut bytes = bom.to_vec();
        text.encode_utf16().for_each(|u| bytes.extend(unit(u)));
        bytes
    }

    #[test]
    fn decodes_boms() {
        assert_eq!(decode(b"\xEF\xBB\xBFhello").as_deref(), Some("hello"));
        let le = utf16("héllo", [0xFF, 0xFE], u16::to_le_bytes);
        assert_eq!(decode(&le).as_deref(), Some("héllo"));
        let be = utf16("héllo", [0xFE, 0xFF], u16::to_be_bytes);
        assert_eq!(decode(&be).as_deref(), Some("héllo"));
    }

    #[test]
    fn binary_is_none() {
        assert_eq!(decode(b"ab\0cd"), None);
        assert_eq!(decode(b"plain").as_deref(), Some("plain"));
    }

    #[test]
    fn respects_limit_and_folders() {
        let dir = std::env::temp_dir().join(format!("fm-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "0123456789").unwrap();
        let no = AtomicBool::new(false);
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(
            document_text(&file, &meta, 100, &no).as_deref(),
            Some("0123456789")
        );
        assert_eq!(document_text(&file, &meta, 5, &no), None);
        let dir_meta = std::fs::metadata(&dir).unwrap();
        assert_eq!(document_text(&dir, &dir_meta, 100, &no), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
