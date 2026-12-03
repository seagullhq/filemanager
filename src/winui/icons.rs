//! Icons from Fluent UI System Icons (see `assets/icons/LICENSE`), drawn in any colour.

use std::cell::RefCell;
use std::collections::HashMap;

use resvg::{tiny_skia, usvg};
use windows_reactor::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

use super::theme::Palette;
use crate::fs::Entry;

macro_rules! icons {
    ($($variant:ident $name:ident = $file:literal;)*) => {
        /// One of the built-in icons.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$variant,)*];

            /// The SVG text of the icon.
            fn source(self) -> &'static str {
                match self {
                    $(Self::$variant => include_str!(concat!("../../assets/icons/", $file, ".svg")),)*
                }
            }
        }

        $(pub const $name: Icon = Icon::$variant;)*
    };
}

icons! {
    AppWindow APP_WINDOW = "app-window";
    ArrowLeft ARROW_LEFT = "arrow-left";
    ArrowRight ARROW_RIGHT = "arrow-right";
    ArrowUp ARROW_UP = "arrow-up";
    ArrowUpDown ARROW_UP_DOWN = "arrow-up-down";
    Check CHECK = "check";
    ChevronDown CHEVRON_DOWN = "chevron-down";
    ChevronRight CHEVRON_RIGHT = "chevron-right";
    ChevronUp CHEVRON_UP = "chevron-up";
    ClipboardPaste CLIPBOARD_PASTE = "clipboard-paste";
    Clock CLOCK = "clock";
    Copy COPY = "copy";
    Disc DISC = "disc";
    Download DOWNLOAD = "download";
    Ellipsis ELLIPSIS = "ellipsis";
    Eye EYE = "eye";
    File FILE = "file";
    FileArchive FILE_ARCHIVE = "file-archive";
    FileBraces FILE_BRACES = "file-braces";
    FileCode FILE_CODE = "file-code";
    FileImage FILE_IMAGE = "file-image";
    FileMusic FILE_MUSIC = "file-music";
    FileSpreadsheet FILE_SPREADSHEET = "file-spreadsheet";
    FileTerminal FILE_TERMINAL = "file-terminal";
    FileText FILE_TEXT = "file-text";
    FileVideo FILE_VIDEO = "file-video-camera";
    Folder FOLDER = "folder";
    FolderOpen FOLDER_OPEN = "folder-open";
    HardDrive HARD_DRIVE = "hard-drive";
    House HOUSE = "house";
    Image IMAGE = "image";
    Info INFO = "info";
    Monitor MONITOR = "monitor";
    Music MUSIC = "music";
    PanelLeft PANEL_LEFT = "panel-left";
    PanelRight PANEL_RIGHT = "panel-right";
    Pencil PENCIL = "pencil";
    Pin PIN = "pin";
    Plus PLUS = "plus";
    Presentation PRESENTATION = "presentation";
    Redo REDO = "redo-2";
    Refresh REFRESH = "refresh-cw";
    Scissors SCISSORS = "scissors";
    Search SEARCH = "search";
    SearchX SEARCH_X = "search-x";
    Settings SETTINGS = "settings";
    Trash TRASH = "trash";
    TriangleAlert TRIANGLE_ALERT = "triangle-alert";
    Undo UNDO = "undo-2";
    User USER = "user";
    Video VIDEO = "video";
    X X = "x";
}

type Key = (Icon, [u8; 3], u32);

thread_local! {
    /// Each icon is drawn once for each colour and size; views are built on the UI thread.
    static CACHE: RefCell<HashMap<Key, Option<EncodedImage>>> = RefCell::default();
}

/// `icon` in `color`, `size` wide and high.
pub fn show(icon: Icon, color: Color, size: f64) -> View {
    // SAFETY: takes no arguments and only reads the display setting.
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let pixels = (size * f64::from(dpi) / 96.0).ceil() as u32;
    let key = (icon, [color.r, color.g, color.b], pixels);
    let image = CACHE.with_borrow_mut(|cache| {
        cache
            .entry(key)
            .or_insert_with(|| draw(icon, key.1, pixels))
            .clone()
    });
    match image {
        Some(image) => Image::new()
            .source_data(image)
            .width(size)
            .height(size)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
        None => Border::new().width(size).height(size).into(),
    }
}

/// The icon of `entry` and its colour, which tells the kinds of files apart.
pub fn of_entry(entry: &Entry, palette: &Palette, colored: bool, size: f64) -> View {
    if entry.is_broken {
        return show(TRIANGLE_ALERT, palette.red, size);
    }
    // Plain icons keep the accent on folders, to tell them from files.
    if entry.is_dir {
        return show(FOLDER, palette.accent, size);
    }
    let mut buffer = [0; 8];
    let extension = entry
        .path
        .extension()
        .map_or("", |e| lowercase(e.as_encoded_bytes(), &mut buffer));
    let (icon, color) = match extension {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "svg" | "webp" | "ico" => {
            (FILE_IMAGE, palette.magenta)
        }
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => (FILE_MUSIC, palette.cyan),
        "mp4" | "mkv" | "avi" | "mov" | "webm" => (FILE_VIDEO, palette.yellow),
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" => (FILE_ARCHIVE, palette.yellow),
        "pdf" => (FILE_TEXT, palette.red),
        "txt" | "md" | "doc" | "docx" | "odt" | "rtf" => (FILE_TEXT, palette.accent),
        "csv" | "xls" | "xlsx" | "ods" => (FILE_SPREADSHEET, palette.green),
        "ppt" | "pptx" | "odp" => (PRESENTATION, palette.red),
        "rs" | "js" | "ts" | "jsx" | "tsx" | "py" | "c" | "cpp" | "h" | "cs" | "java" | "go"
        | "html" | "css" => (FILE_CODE, palette.green),
        "json" | "toml" | "yaml" | "yml" | "xml" => (FILE_BRACES, palette.cyan),
        "exe" | "msi" | "app" => (APP_WINDOW, palette.accent),
        "sh" | "bat" | "cmd" | "ps1" => (FILE_TERMINAL, palette.green),
        "iso" | "img" => (DISC, palette.muted),
        _ => (FILE, palette.muted),
    };
    let color = if colored { color } else { palette.muted };
    show(icon, color, size)
}

/// `extension` in lower case, held in `buffer`; empty if it is longer than any known one.
fn lowercase<'a>(extension: &[u8], buffer: &'a mut [u8; 8]) -> &'a str {
    let Some(target) = buffer.get_mut(..extension.len()) else {
        return "";
    };
    target.copy_from_slice(extension);
    target.make_ascii_lowercase();
    std::str::from_utf8(target).unwrap_or_default()
}

/// `source` with its single colour changed to `color`. Unpainted parts stay unpainted.
fn recolor(source: &str, [r, g, b]: [u8; 3]) -> String {
    let color = format!("#{r:02x}{g:02x}{b:02x}");
    let quoted = format!("\"{color}\"");
    let mut source = source.replace("currentColor", &color);
    for black in ["\"#212121\"", "\"#000000\"", "\"#000\""] {
        source = source.replace(black, &quoted);
    }
    // Shapes without a fill are black unless they inherit one from the root.
    if let Some(start) = source.find("<svg")
        && let Some(length) = source[start..].find('>')
        && !source[start..start + length].contains(" fill=")
    {
        source.insert_str(start + "<svg".len(), &format!(" fill={quoted}"));
    }
    source
}

fn draw(icon: Icon, color: [u8; 3], pixels: u32) -> Option<EncodedImage> {
    let source = recolor(icon.source(), color);
    let tree = usvg::Tree::from_str(&source, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(pixels, pixels)?;
    let target = pixels as f32;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(
            target / tree.size().width(),
            target / tree.size().height(),
        ),
        &mut pixmap.as_mut(),
    );
    // PNG stores colours that are not multiplied by their transparency.
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    encode(pixels, &rgba)
}

fn encode(side: u32, rgba: &[u8]) -> Option<EncodedImage> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side, side);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(rgba).ok()?;
    writer.finish().ok()?;
    Some(EncodedImage::new(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws_in_the_requested_color() {
        let color = [200, 40, 90];
        for &icon in Icon::ALL {
            usvg::Tree::from_str(&recolor(icon.source(), color), &usvg::Options::default())
                .unwrap_or_else(|error| panic!("{icon:?}: {error}"));
            for size in [16, 20, 32, 48] {
                let image = draw(icon, color, size).expect("drawn");
                let mut reader = png::Decoder::new(std::io::Cursor::new(image.as_bytes()))
                    .read_info()
                    .expect("PNG header");
                let mut rgba = vec![0; reader.output_buffer_size().expect("size")];
                reader.next_frame(&mut rgba).expect("PNG data");
                // Thin lines may cover no pixel fully at small sizes.
                let painted: Vec<_> = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[3] >= 128)
                    .collect();
                assert!(!painted.is_empty(), "{icon:?} at {size} draws nothing");
                // Dividing out the transparency may round a channel by one.
                for pixel in painted {
                    assert!(
                        pixel.iter().zip(color).all(|(&a, b)| a.abs_diff(b) <= 1),
                        "{icon:?} at {size}: {pixel:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn extensions_are_lowercased() {
        let mut buffer = [0; 8];
        assert_eq!(lowercase(b"JPeG", &mut buffer), "jpeg");
        assert_eq!(lowercase(b"much-too-long", &mut buffer), "");
    }
}
