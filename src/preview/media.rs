//! Duration and picture size of audio and video files, read through the
//! Windows media property API (`StorageFile` content properties).
//!
//! The calls block until Windows answers, so run them on a worker thread.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Storage::StorageFile;
use windows::core::HSTRING;

use super::pdf::ensure_winrt;

/// What Windows reports about a media file. Missing values are `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MediaInfo {
    pub duration: Option<Duration>,
    /// Width and height in pixels; only video files have them.
    pub dimensions: Option<(u32, u32)>,
}

/// The kind of media, judged by the extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    Video,
}

/// The media kind for a file name, or `None` for other files.
pub fn kind_for(path: &Path) -> Option<MediaKind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "wma" | "opus" => Some(MediaKind::Audio),
        "mp4" | "m4v" | "mkv" | "mov" | "wmv" | "avi" | "webm" | "mpg" | "mpeg" => {
            Some(MediaKind::Video)
        }
        _ => None,
    }
}

/// Reads the duration (and for video, the dimensions) of the file at `path`.
pub fn read(path: &Path) -> Result<MediaInfo> {
    ensure_winrt();
    let kind = kind_for(path)
        .with_context(|| format!("{} is not an audio or video file", path.display()))?;
    let text = path
        .to_str()
        .with_context(|| format!("The path {} is not valid text", path.display()))?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(text))
        .context("Cannot open the file")?
        .join()
        .context("Cannot open the file")?;
    let properties = file
        .Properties()
        .context("Cannot read the file properties")?;
    match kind {
        MediaKind::Audio => {
            let music = properties
                .GetMusicPropertiesAsync()?
                .join()
                .context("Cannot read the audio properties")?;
            Ok(MediaInfo {
                duration: duration_of(music.Duration()?.Duration),
                dimensions: None,
            })
        }
        MediaKind::Video => {
            let video = properties
                .GetVideoPropertiesAsync()?
                .join()
                .context("Cannot read the video properties")?;
            let width = video.Width()?;
            let height = video.Height()?;
            Ok(MediaInfo {
                duration: duration_of(video.Duration()?.Duration),
                dimensions: (width > 0 && height > 0).then_some((width, height)),
            })
        }
    }
}

/// Converts WinRT ticks (100 nanoseconds) to a duration. Zero or negative means unknown.
fn duration_of(ticks: i64) -> Option<Duration> {
    let ticks = u64::try_from(ticks).ok().filter(|&ticks| ticks > 0)?;
    Some(Duration::from_nanos(ticks.saturating_mul(100)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_extension() {
        assert_eq!(kind_for(Path::new("a.MP3")), Some(MediaKind::Audio));
        assert_eq!(kind_for(Path::new("a.mkv")), Some(MediaKind::Video));
        assert_eq!(kind_for(Path::new("a.txt")), None);
    }

    #[test]
    fn ticks_convert_and_unknown_is_none() {
        assert_eq!(duration_of(10_000_000), Some(Duration::from_secs(1)));
        assert_eq!(duration_of(0), None);
        assert_eq!(duration_of(-5), None);
    }

    /// A unique temp folder, removed when the test ends (even if it fails).
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir()
                .join(format!("filemanager-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp folder");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A mono 16-bit PCM WAV file of silence, exactly one second long.
    fn one_second_wav() -> Vec<u8> {
        let sample_rate: u32 = 8000;
        let data_len: u32 = sample_rate * 2; // 2 bytes per mono 16-bit sample
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        wav
    }

    #[test]
    fn wav_duration_is_about_one_second() {
        let dir = TempDir::new("media-wav");
        let path = dir.0.join("one.wav");
        std::fs::write(&path, one_second_wav()).unwrap();
        let info = read(&path).unwrap();
        let duration = info.duration.expect("Windows reported no duration");
        assert!(
            (0.9..=1.1).contains(&duration.as_secs_f64()),
            "duration was {duration:?}"
        );
        assert_eq!(info.dimensions, None);
    }
}
