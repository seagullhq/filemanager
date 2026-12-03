//! Renders PDF pages to PNG bytes with the Windows PDF engine (`Windows.Data.Pdf`).
//!
//! The calls block until the WinRT operations finish, so run them on a worker
//! thread, never on the window thread.

use std::path::Path;

use anyhow::{Context, Result, bail};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::BitmapEncoder;
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::HSTRING;

/// Pages are rendered no wider than this unless the caller asks for less.
pub const MAX_WIDTH: u32 = 1600;

/// Opens the PDF at `path`. Fails for files that are not PDFs or need a password.
fn open(path: &Path) -> Result<PdfDocument> {
    ensure_winrt();
    let text = path
        .to_str()
        .with_context(|| format!("The path {} is not valid text", path.display()))?;
    let file: StorageFile = StorageFile::GetFileFromPathAsync(&HSTRING::from(text))
        .context("Cannot open the PDF file")?
        .join()
        .context("Cannot open the PDF file")?;
    PdfDocument::LoadFromFileAsync(&file)
        .context("Cannot read the PDF")?
        .join()
        .context("Cannot read the PDF (it may be damaged or protected)")
}

/// The number of pages in the PDF at `path`.
pub fn page_count(path: &Path) -> Result<u32> {
    let document = open(path)?;
    document.PageCount().context("Cannot count the pages")
}

/// Renders one page (zero based) as PNG bytes, `max_width` pixels wide at most.
/// The height follows the aspect ratio of the page.
pub fn render_page_png(path: &Path, page_index: u32, max_width: u32) -> Result<Vec<u8>> {
    let document = open(path)?;
    let count = document.PageCount().context("Cannot count the pages")?;
    if page_index >= count {
        bail!(
            "The PDF has {count} pages; page {} does not exist",
            page_index + 1
        );
    }
    let page = document
        .GetPage(page_index)
        .context("Cannot open the page")?;
    let size = page.Size().context("Cannot read the page size")?;
    let width = max_width.clamp(1, MAX_WIDTH);
    let scale = width as f32 / size.Width.max(1.0);
    let height = (size.Height * scale).round().max(1.0) as u32;

    let options = PdfPageRenderOptions::new().context("Cannot create the render options")?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;

    let stream = InMemoryRandomAccessStream::new().context("Cannot create a buffer")?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)
        .context("Cannot render the page")?
        .join()
        .context("Cannot render the page")?;
    stream.Seek(0)?;
    let length = u32::try_from(stream.Size()?).context("The rendered page is too large")?;
    let reader = DataReader::CreateDataReader(&stream)?;
    reader.LoadAsync(length)?.join()?;
    let mut bytes = vec![0u8; length as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

/// Initialises WinRT for this thread. Repeated calls are harmless; a thread
/// that was already set up in another mode keeps its mode.
pub(crate) fn ensure_winrt() {
    // SAFETY: RoInitialize only changes the apartment state of the calling thread.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Builds a one-page PDF with a correct cross-reference table.
    fn one_page_pdf() -> Vec<u8> {
        let content = "0 0 1 rg 10 10 100 50 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let xref_at = pdf.len();
        let size = objects.len() + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        // Each entry is exactly 20 bytes, as the format requires.
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n")
                .as_bytes(),
        );
        pdf
    }

    #[test]
    fn counts_pages_of_a_one_page_pdf() {
        let dir = TempDir::new("pdf-count");
        let path = dir.0.join("one.pdf");
        std::fs::write(&path, one_page_pdf()).unwrap();
        assert_eq!(page_count(&path).unwrap(), 1);
    }

    #[test]
    fn renders_first_page_as_png() {
        let dir = TempDir::new("pdf-render");
        let path = dir.0.join("one.pdf");
        std::fs::write(&path, one_page_pdf()).unwrap();
        let bytes = render_page_png(&path, 0, 400).unwrap();
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
    }

    #[test]
    fn page_past_the_end_is_an_error() {
        let dir = TempDir::new("pdf-range");
        let path = dir.0.join("one.pdf");
        std::fs::write(&path, one_page_pdf()).unwrap();
        assert!(render_page_png(&path, 1, 400).is_err());
    }
}
