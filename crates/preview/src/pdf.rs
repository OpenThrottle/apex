//! A PDF's first pages drawn as PNG pictures (hayro, pure Rust), so every platform's web view
//! shows them the same and no script or link of the file's reaches the app.

use std::panic::{AssertUnwindSafe, catch_unwind};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

/// The width a page is drawn at, in pixels.
const PAGE_WIDTH: f32 = 1200.0;
/// The tallest a page is drawn, in pixels, however long and narrow it is.
const MAX_PAGE_HEIGHT: f32 = 3600.0;

/// Why a PDF cannot be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// It needs a password.
    Locked,
    Damaged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pages {
    /// PNG pictures of the first pages.
    pub images: Vec<Vec<u8>>,
    /// How many the file has.
    pub total: usize,
}

/// Draw at most `limit` pages of `bytes`.
///
/// # Errors
/// [`PdfError`] when the file is locked or cannot be read.
pub fn pages(bytes: &[u8], limit: usize) -> Result<Pages, PdfError> {
    // A malformed file must never take the app down with it.
    catch_unwind(AssertUnwindSafe(|| draw(bytes, limit))).unwrap_or(Err(PdfError::Damaged))
}

fn draw(bytes: &[u8], limit: usize) -> Result<Pages, PdfError> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|err| match err {
        LoadPdfError::Decryption(_) => PdfError::Locked,
        LoadPdfError::Invalid => PdfError::Damaged,
    })?;
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let all = pdf.pages();
    let mut images = Vec::new();
    for page in all.iter().take(limit) {
        let (width, height) = page.render_dimensions();
        if !(width >= 1.0 && height >= 1.0) {
            return Err(PdfError::Damaged);
        }
        let scale = (PAGE_WIDTH / width).min(MAX_PAGE_HEIGHT / height);
        let pixmap = render(
            page,
            &cache,
            &interpreter,
            &settings,
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        images.push(pixmap.into_png().map_err(|_| PdfError::Damaged)?);
    }
    if images.is_empty() {
        return Err(PdfError::Damaged);
    }
    Ok(Pages {
        images,
        total: all.len(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A one-page PDF saying `text`, with a correct cross-reference table.
    pub(crate) fn document(text: &str, trailer_extra: &str) -> Vec<u8> {
        let stream = format!("BT /F1 24 Tf 40 100 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", n + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size 6 /Root 1 0 R {trailer_extra}>>\nstartxref\n{xref}\n%%EOF\n"
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn a_page_is_drawn_as_a_png() {
        let drawn = pages(&document("Hello", ""), 5);
        let drawn = drawn.as_ref().map(|p| (p.total, p.images.len()));
        assert_eq!(drawn, Ok((1, 1)));
    }

    #[test]
    fn garbage_is_damaged_and_an_unknown_lock_is_locked() {
        assert_eq!(pages(b"%PDF-1.7\nnothing else", 5), Err(PdfError::Damaged));
        let owner = "0".repeat(64);
        let locked = document(
            "secret",
            &format!(
                "/Encrypt << /Filter /Standard /V 1 /R 2 /O <{owner}> /U <{owner}> /P -4 >> \
                 /ID [<00> <00>] "
            ),
        );
        assert_eq!(pages(&locked, 5), Err(PdfError::Locked));
    }
}
