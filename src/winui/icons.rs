//! Line icons from Lucide (see `assets/icons/LICENSE`), drawn in any colour.

use std::cell::RefCell;
use std::collections::HashMap;

use resvg::{tiny_skia, usvg};
use windows_reactor::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

use super::theme::Palette;
use crate::fs::Entry;

/// The source of an icon.
pub type Icon = &'static str;

macro_rules! icons {
    ($($name:ident = $file:literal;)*) => {
        $(pub const $name: Icon = include_str!(concat!("../../assets/icons/", $file, ".svg"));)*
    };
}

icons! {
    APP_WINDOW = "app-window";
    ARROW_LEFT = "arrow-left";
    ARROW_RIGHT = "arrow-right";
    ARROW_UP = "arrow-up";
    ARROW_UP_DOWN = "arrow-up-down";
    CHECK = "check";
    CHEVRON_DOWN = "chevron-down";
    CHEVRON_RIGHT = "chevron-right";
    CHEVRON_UP = "chevron-up";
    CLIPBOARD_PASTE = "clipboard-paste";
    CLOCK = "clock";
    COPY = "copy";
    DISC = "disc";
    DOWNLOAD = "download";
    ELLIPSIS = "ellipsis";
    EYE = "eye";
    FILE = "file";
    FILE_ARCHIVE = "file-archive";
    FILE_BRACES = "file-braces";
    FILE_CODE = "file-code";
    FILE_IMAGE = "file-image";
    FILE_MUSIC = "file-music";
    FILE_SPREADSHEET = "file-spreadsheet";
    FILE_TERMINAL = "file-terminal";
    FILE_TEXT = "file-text";
    FILE_VIDEO = "file-video-camera";
    FOLDER = "folder";
    FOLDER_OPEN = "folder-open";
    HARD_DRIVE = "hard-drive";
    HOUSE = "house";
    IMAGE = "image";
    INFO = "info";
    MONITOR = "monitor";
    MUSIC = "music";
    PANEL_LEFT = "panel-left";
    PANEL_RIGHT = "panel-right";
    PENCIL = "pencil";
    PIN = "pin";
    PLUS = "plus";
    PRESENTATION = "presentation";
    REDO = "redo-2";
    REFRESH = "refresh-cw";
    SCISSORS = "scissors";
    SEARCH = "search";
    SEARCH_X = "search-x";
    SETTINGS = "settings";
    TRASH = "trash";
    TRIANGLE_ALERT = "triangle-alert";
    UNDO = "undo-2";
    USER = "user";
    VIDEO = "video";
    X = "x";
}

type Key = (usize, [u8; 3], u32);

thread_local! {
    /// Each icon is drawn once for each colour and size; views are built on the UI thread.
    static CACHE: RefCell<HashMap<Key, Option<EncodedImage>>> = RefCell::default();
}

/// `icon` in `color`, `size` wide and high.
pub fn show(icon: Icon, color: Color, size: f64) -> View {
    // SAFETY: takes no arguments and only reads the display setting.
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let pixels = (size * f64::from(dpi) / 96.0).ceil() as u32;
    let key = (icon.as_ptr() as usize, [color.r, color.g, color.b], pixels);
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
    let extension = entry
        .path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let (icon, color) = match extension.as_str() {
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

fn draw(icon: Icon, [r, g, b]: [u8; 3], pixels: u32) -> Option<EncodedImage> {
    let source = icon.replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}"));
    let tree = usvg::Tree::from_str(&source, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(pixels, pixels)?;
    let scale = pixels as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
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
