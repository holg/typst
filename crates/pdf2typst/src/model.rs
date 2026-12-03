//! The data model shared by the extractors (vector text and OCR), the
//! analysis and the Typst emitter.
//!
//! All coordinates are in PDF points with the origin at the top-left corner
//! of the page, so `y` grows downwards like in Typst.

use serde::Serialize;

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const BLACK: Rgb = Rgb(0, 0, 0);
    pub const WHITE: Rgb = Rgb(255, 255, 255);

    pub fn from_unit(r: f32, g: f32, b: f32) -> Self {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Rgb(c(r), c(g), c(b))
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// Perceived brightness, 0–255.
    pub fn luma(self) -> f32 {
        0.299 * self.0 as f32 + 0.587 * self.1 as f32 + 0.114 * self.2 as f32
    }

    /// Spread between the strongest and the weakest channel (0 for greys).
    pub fn chroma(self) -> u8 {
        let max = self.0.max(self.1).max(self.2);
        let min = self.0.min(self.1).min(self.2);
        max - min
    }

    pub fn dist(self, other: Rgb) -> f32 {
        let d = |a: u8, b: u8| {
            let d = f32::from(a) - f32::from(b);
            d * d
        };
        (d(self.0, other.0) + d(self.1, other.1) + d(self.2, other.2)).sqrt()
    }
}

/// Where the text of a page came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Real text in the PDF: fonts, sizes and colours are exact.
    Vector,
    /// Recognised from pixels: the style is measured from the glyph shapes.
    Ocr,
}

/// A run of text in one style.
#[derive(Debug, Clone, Serialize)]
pub struct Span {
    pub text: String,
    /// Left edge.
    pub x: f32,
    pub width: f32,
    /// Baseline position, measured from the top of the page.
    pub baseline: f32,
    /// Font size in points.
    pub size: f32,
    /// Font family, if known (vector text only).
    pub font: Option<String>,
    pub weight: u16,
    pub italic: bool,
    pub color: Rgb,
    /// Stroke width relative to the font size (OCR only). The weight of OCR
    /// spans is decided later, relative to the body text of the document.
    pub stroke: Option<f32>,
    /// Recognition confidence (1.0 for vector text).
    pub conf: f32,
}

impl Span {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }
}

/// One line of text: style runs from left to right on a shared baseline.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn left(&self) -> f32 {
        self.spans.first().map_or(0.0, |s| s.x)
    }

    pub fn right(&self) -> f32 {
        self.spans.iter().map(Span::right).fold(0.0, f32::max)
    }

    pub fn width(&self) -> f32 {
        self.right() - self.left()
    }

    /// The baseline of the largest run (superscripts do not move the line).
    pub fn baseline(&self) -> f32 {
        self.dominant().map_or(0.0, |s| s.baseline)
    }

    /// The largest font size in the line.
    pub fn size(&self) -> f32 {
        self.spans.iter().map(|s| s.size).fold(0.0, f32::max)
    }

    /// The run with the most characters.
    pub fn dominant(&self) -> Option<&Span> {
        self.spans.iter().max_by_key(|s| s.text.chars().count())
    }

    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

/// A filled rectangle or a line: rules, dividers and colour bars.
#[derive(Debug, Clone, Serialize)]
pub struct Rule {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub color: Rgb,
}

/// Everything extracted from one page.
#[derive(Debug, Clone, Serialize)]
pub struct Page {
    pub index: usize,
    pub width: f32,
    pub height: f32,
    pub origin: Origin,
    pub lines: Vec<Line>,
    pub rules: Vec<Rule>,
}
