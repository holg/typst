//! Reconstructs a Typst document from a PDF.
//!
//! 1. **Extract** every page: real text with its fonts, sizes and colours
//!    when the PDF has a text layer ([`vector`]), otherwise `PaddleOCR` on a
//!    rendered page image plus pixel measurements of the glyphs ([`ocr`],
//!    [`measure`]).
//! 2. **Analyse** the pages ([`analyze`]): a style sheet (body text,
//!    headings, inline styles), blocks with alignment and line breaks, page
//!    size, margins, line and paragraph spacing.
//! 3. **Emit** Typst source ([`emit`]) as a flowing, editable document or
//!    with every block at its original position.
//!
//! Everything is pure Rust and also builds for `wasm32-unknown-unknown`.

pub mod analyze;
pub mod compare;
#[cfg(feature = "burn")]
mod dbnet;
pub mod emit;
pub mod measure;
pub mod model;
pub mod ocr;
#[cfg(feature = "burn")]
mod ocr_burn;
pub mod raster;
pub mod vector;

use pdf_oxide::PdfDocument;
use serde::Deserialize;

pub use analyze::{Analysis, analyze};
pub use compare::{Comparison, compare};
pub use emit::{Mode, emit};
pub use model::{Origin, Page};
pub use ocr::{Engine, Ocr, Timing};
pub use raster::Raster;

/// When to run OCR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrPolicy {
    /// Only on pages without visible text.
    Auto,
    /// On every page, ignoring the text layer.
    Always,
    /// Never: pages without text stay empty.
    Never,
}

impl std::str::FromStr for OcrPolicy {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            _ => Err(format!(
                "unknown OCR policy `{s}` (expected `auto`, `always` or `never`)"
            )),
        }
    }
}

/// Resolution for OCR page images.
pub const DEFAULT_DPI: f32 = 300.0;

/// An opened PDF.
pub struct Document {
    oxide: PdfDocument,
    pdf: hayro::hayro_syntax::Pdf,
    pages: usize,
}

impl Document {
    pub fn open(bytes: Vec<u8>) -> Result<Self, String> {
        let pdf = raster::open(bytes.clone())?;
        let oxide = PdfDocument::from_bytes(bytes)
            .map_err(|e| format!("cannot read PDF: {e}"))?;
        let pages = oxide
            .page_count()
            .map_err(|e| format!("cannot read PDF pages: {e}"))?;
        Ok(Self { oxide, pdf, pages })
    }

    pub fn page_count(&self) -> usize {
        self.pages
    }

    /// Page box: left, top (in PDF coordinates, y up), width and height.
    fn page_box(&self, index: usize) -> (f32, f32, f32, f32) {
        let (x0, y0, x1, y1) = self
            .oxide
            .get_page_media_box(index)
            .unwrap_or((0.0, 0.0, 595.28, 841.89));
        (x0.min(x1), y0.max(y1), (x1 - x0).abs(), (y1 - y0).abs())
    }

    /// Whether the page has no visible text, so its text must come from OCR.
    pub fn needs_ocr(&self, index: usize) -> bool {
        vector::visible_chars(&self.oxide, index) < 10
    }

    pub fn render(&self, index: usize, dpi: f32) -> Option<Raster> {
        raster::render(&self.pdf, index, dpi)
    }

    /// Extracts one page, with OCR if the policy asks for it.
    pub fn extract(
        &self,
        index: usize,
        ocr: Option<&Ocr>,
        policy: OcrPolicy,
        dpi: f32,
    ) -> Result<Page, String> {
        pollster::block_on(self.extract_async(index, ocr, policy, dpi))
    }

    /// [`Document::extract`] for OCR engines that read their results back
    /// asynchronously (WebGPU in the browser).
    pub async fn extract_async(
        &self,
        index: usize,
        ocr: Option<&Ocr>,
        policy: OcrPolicy,
        dpi: f32,
    ) -> Result<Page, String> {
        let (left, top, width, height) = self.page_box(index);
        let use_ocr = match policy {
            OcrPolicy::Always => true,
            OcrPolicy::Never => false,
            OcrPolicy::Auto => self.needs_ocr(index),
        };
        let (lines, rules, origin) = if use_ocr {
            let ocr = ocr.ok_or_else(|| {
                format!("page {} has no text layer: OCR models are needed", index + 1)
            })?;
            let clock = web_time::Instant::now();
            let raster = self
                .render(index, dpi)
                .ok_or_else(|| format!("cannot render page {}", index + 1))?;
            let render = clock.elapsed().as_secs_f64() * 1e3;
            let (lines, rules) = ocr.page_async(&raster).await?;
            ocr.set_render_time(render);
            (lines, rules, Origin::Ocr)
        } else {
            let mut lines = vector::extract(&self.oxide, index, top)?;
            let mut rules = vector::extract_rules(&self.pdf, index);
            if left != 0.0 {
                lines.iter_mut().flat_map(|l| &mut l.spans).for_each(|s| s.x -= left);
                rules.iter_mut().for_each(|r| r.x -= left);
            }
            (lines, rules, Origin::Vector)
        };
        Ok(Page { index, width, height, origin, lines, rules })
    }

    /// Extracts all pages.
    pub fn extract_all(
        &self,
        ocr: Option<&Ocr>,
        policy: OcrPolicy,
        dpi: f32,
    ) -> Result<Vec<Page>, String> {
        (0..self.pages).map(|i| self.extract(i, ocr, policy, dpi)).collect()
    }
}
