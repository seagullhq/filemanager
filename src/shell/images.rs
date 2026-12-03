//! System thumbnails as PNG images.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
#[cfg(test)]
use windows::Win32::UI::Shell::SIIGBF_ICONONLY;
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_RESIZETOFIT,
    SIIGBF_THUMBNAILONLY,
};
use windows::core::PCWSTR;

use super::{Com, shell_path, wide};

/// The largest size that can be asked for, in pixels.
pub const MAX_SIZE: u32 = 1024;

/// A bitmap, deleted when dropped.
struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: the bitmap belongs to this value and is deleted once.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

/// The icon of an existing file, folder or drive, as a PNG that fits in a square
/// of `size` pixels.
#[cfg(test)]
pub fn icon(path: &Path, size: u32) -> Result<Vec<u8>> {
    render(path, size, SIIGBF_ICONONLY)
}

/// The thumbnail of an existing item as a PNG that fits in a square of `size`
/// pixels, keeping its proportions. Fails if the system has no thumbnail for it;
/// show an icon then.
pub fn thumbnail(path: &Path, size: u32) -> Result<Vec<u8>> {
    render(path, size, SIIGBF_THUMBNAILONLY)
}

fn render(path: &Path, size: u32, kind: SIIGBF) -> Result<Vec<u8>> {
    ensure!(
        (1..=MAX_SIZE).contains(&size),
        "The image size must be from 1 to {MAX_SIZE} pixels"
    );
    // Declared first, so that COM outlives the objects below.
    let _com = Com::init()?;
    let name = wide(shell_path(path)?);
    let side = size as i32;
    // SAFETY: `name` is null terminated and outlives the call.
    let bitmap = unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)
                .with_context(|| format!("Cannot find {}", path.display()))?;
        let wanted = SIZE { cx: side, cy: side };
        Bitmap(
            factory
                .GetImage(wanted, SIIGBF_RESIZETOFIT | kind)
                .with_context(|| format!("No image for {}", path.display()))?,
        )
    };
    let (width, height, mut pixels) = read_pixels(&bitmap)?;
    to_rgba(&mut pixels);
    encode(width, height, &pixels)
}

/// The size and the pixels of a bitmap, top row first, four bytes each in the
/// order blue, green, red, alpha.
fn read_pixels(bitmap: &Bitmap) -> Result<(u32, u32, Vec<u8>)> {
    let mut shape = BITMAP::default();
    // SAFETY: `shape` has the size that is passed.
    let read = unsafe {
        GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut shape).cast()),
        )
    };
    ensure!(read != 0, "Cannot read the image");
    let (width, height) = (shape.bmWidth, shape.bmHeight.saturating_abs());
    // A shell extension decides the size, so it is checked before allocating.
    let limit = 4 * MAX_SIZE as i32;
    ensure!(
        (1..=limit).contains(&width) && (1..=limit).contains(&height),
        "The image has an unusable size"
    );
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // A negative height asks for the top row first.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            // `BI_RGB`
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: `pixels` holds `height` rows of `width` pixels of 32 bits, as
    // described by `info`. The screen context is released right after.
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(
            screen,
            bitmap.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        rows
    };
    ensure!(rows == height, "Cannot read the image");
    Ok((width as u32, height as u32, pixels))
}

/// Turns the premultiplied BGRA of the shell into the straight RGBA of PNG.
/// An image whose alpha is zero everywhere has no alpha channel and is opaque.
fn to_rgba(pixels: &mut [u8]) {
    let opaque = pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if opaque {
            pixel[3] = 255;
            continue;
        }
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                let straight = (u32::from(*channel) * 255 + alpha / 2) / alpha;
                *channel = straight.min(255) as u8;
            }
        }
    }
}

fn encode(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>> {
    const FAILED: &str = "Cannot encode the image";
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().context(FAILED)?;
    writer.write_image_data(pixels).context(FAILED)?;
    writer.finish().context(FAILED)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{encode, icon, thumbnail, to_rgba};
    use crate::shell::TempDir;

    /// The size of a PNG and its pixels.
    fn decode(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        (frame.width, frame.height, pixels)
    }

    #[test]
    fn pixels_are_converted() {
        let mut mixed = [0, 64, 128, 128, 9, 9, 9, 0];
        to_rgba(&mut mixed);
        assert_eq!(mixed, [255, 128, 0, 128, 9, 9, 9, 0]);
        let mut without_alpha = [1, 2, 3, 0];
        to_rgba(&mut without_alpha);
        assert_eq!(without_alpha, [3, 2, 1, 255]);
    }

    #[test]
    fn icons_are_made_on_a_background_thread() {
        let folder = TempDir::new("icon");
        let file = folder.0.join("a.txt");
        std::fs::write(&file, "icon").unwrap();
        std::thread::spawn(move || {
            for path in [file.as_path(), file.parent().unwrap()] {
                for size in [16, 48, 256] {
                    let (width, height, pixels) = decode(&icon(path, size).unwrap());
                    assert_eq!((width, height), (size, size));
                    assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
                }
            }
        })
        .join()
        .unwrap();
    }

    /// A red picture with a blue lower half shows that colours and rows are
    /// in the right order.
    #[test]
    fn thumbnails_keep_proportions_colours_and_orientation() {
        let folder = TempDir::new("thumb");
        let file = folder.0.join("a.png");
        let pixels: Vec<u8> = (0..200)
            .flat_map(|y| {
                let colour = if y < 100 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                std::iter::repeat_n(colour, 400).flatten()
            })
            .collect();
        std::fs::write(&file, encode(400, 200, &pixels).unwrap()).unwrap();
        let (width, height, small) = decode(&thumbnail(&file, 64).unwrap());
        assert_eq!((width, height), (64, 32));
        let at = |x: usize, y: usize| &small[(y * 64 + x) * 4..][..4];
        assert!(at(32, 4)[0] > 200 && at(32, 4)[2] < 50);
        assert!(at(32, 27)[2] > 200 && at(32, 27)[0] < 50);
    }

    #[test]
    fn bad_requests_fail() {
        let folder = TempDir::new("noimage");
        let file = folder.0.join("a.filemanager-no-such-type");
        assert!(icon(&file, 32).is_err());
        std::fs::write(&file, "x").unwrap();
        assert!(thumbnail(&file, 32).is_err());
        assert!(icon(&file, 0).is_err());
        assert!(icon(&file, 5000).is_err());
    }
}
