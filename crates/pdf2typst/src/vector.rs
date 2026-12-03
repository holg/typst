//! Text, fonts and rules from the PDF's own content stream.

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Paint, SoftMask, interpret_page,
};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{BezPath, PathEl, Point as KPoint, Rect as KRect, Shape};
use pdf_oxide::PdfDocument;
use pdf_oxide::layout::TextSpan;

use crate::model::{Line, Rgb, Rule, Span};

/// Extracts the text lines and rules of a page.
pub fn extract(
    doc: &PdfDocument,
    index: usize,
    height: f32,
) -> Result<Vec<Line>, String> {
    let raw = doc
        .extract_spans(index)
        .map_err(|e| format!("page {}: {e}", index + 1))?;
    let spans: Vec<Span> = raw.iter().filter_map(|s| convert(s, height)).collect();
    Ok(group_lines(spans))
}

/// Number of visible, non-whitespace characters on the page. Invisible OCR
/// layers (Tesseract's `GlyphLessFont`) do not count: their positions and
/// styles say nothing about the page's look.
pub fn visible_chars(doc: &PdfDocument, index: usize) -> usize {
    doc.extract_spans(index)
        .map(|spans| {
            spans
                .iter()
                .filter(|s| !s.font_name.contains("GlyphLess"))
                .map(|s| s.text.chars().filter(|c| !c.is_whitespace()).count())
                .sum()
        })
        .unwrap_or(0)
}

fn convert(s: &TextSpan, page_height: f32) -> Option<Span> {
    if s.text.trim().is_empty() || s.rotation_degrees.abs() > 1.0 || s.font_size <= 0.0 {
        return None;
    }
    let font = FontName::parse(&s.font_name);
    let weight = font.weight.unwrap_or(s.font_weight as u16);
    Some(Span {
        text: s.text.clone(),
        x: s.bbox.x,
        width: s.bbox.width,
        baseline: page_height - s.bbox.y,
        size: s.font_size,
        font: Some(font.family),
        weight,
        italic: s.is_italic || font.italic,
        color: Rgb::from_unit(s.color.r, s.color.g, s.color.b),
        stroke: None,
        conf: 1.0,
    })
}

/// Groups spans into lines: spans on (nearly) the same baseline that are not
/// separated by a wide gap. A wide gap starts a new line, so columns and
/// tab-aligned text (dates on the right of a CV) stay apart.
pub fn group_lines(mut spans: Vec<Span>) -> Vec<Line> {
    spans.sort_by(|a, b| a.baseline.total_cmp(&b.baseline).then(a.x.total_cmp(&b.x)));

    let mut rows: Vec<Vec<Span>> = Vec::new();
    for span in spans {
        if let Some(row) = rows.last_mut() {
            let reference = row[0].baseline;
            let size = row.iter().map(|s| s.size).fold(span.size, f32::max);
            if (span.baseline - reference).abs() <= 0.4 * size {
                row.push(span);
                continue;
            }
        }
        rows.push(vec![span]);
    }

    let mut lines = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut current: Vec<Span> = Vec::new();
        for mut span in row {
            if let Some(prev) = current.last() {
                // Fake bold: the same text drawn twice with a tiny offset.
                if prev.text == span.text && (prev.x - span.x).abs() < 0.2 * span.size {
                    continue;
                }
                let gap = span.x - prev.right();
                if gap > 1.5 * prev.size.max(span.size) {
                    lines.push(finish_line(std::mem::take(&mut current)));
                } else if gap > 0.12 * span.size
                    && !prev.text.ends_with(char::is_whitespace)
                    && !span.text.starts_with(char::is_whitespace)
                {
                    span.text.insert(0, ' ');
                }
            }
            current.push(span);
        }
        if !current.is_empty() {
            lines.push(finish_line(current));
        }
    }
    lines
}

fn finish_line(mut spans: Vec<Span>) -> Line {
    if let Some(first) = spans.first_mut() {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = spans.last_mut() {
        last.text = last.text.trim_end().to_string();
    }
    spans.retain(|s| !s.text.is_empty());
    Line { spans }
}

/// Lines and filled rectangles that look like rules, dividers or colour bars.
///
/// Drawn through hayro's interpreter, which resolves every colour space
/// (Typst writes ICC-based colours) and the full transformation matrix.
pub fn extract_rules(pdf: &Pdf, index: usize) -> Vec<Rule> {
    let Some(page) = pdf.pages().get(index) else { return Vec::new() };
    let (w, h) = page.render_dimensions();
    let transform = page.initial_transform(true).to_kurbo();
    let cache = InterpreterCache::new();
    let mut ctx = Context::new(
        transform,
        KRect::new(0.0, 0.0, w as f64, h as f64),
        &cache,
        page.xref(),
        InterpreterSettings::default(),
    );
    let mut collector = RuleCollector { rules: Vec::new(), page_area: (w * h) as f64 };
    interpret_page(page, &mut ctx, &mut collector);
    collector.rules
}

struct RuleCollector {
    rules: Vec<Rule>,
    page_area: f64,
}

impl<'a> Device<'a> for RuleCollector {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        let Paint::Color(color) = &props.paint else { return };
        let [r, g, b, a] = color.to_rgba().to_rgba8();
        if a < 25 {
            return;
        }
        let color = Rgb(r, g, b);
        let path = props.transform * path.clone();
        let bbox = path.bounding_box();
        let scale = props.transform.determinant().abs().sqrt();
        match mode {
            DrawMode::Stroke(stroke) => {
                let t = (stroke.line_width as f64 * scale).max(0.25);
                if bbox.width() >= 10.0 && bbox.height() <= 0.5 {
                    self.push(bbox.x0, bbox.center().y - t / 2.0, bbox.width(), t, color);
                } else if bbox.height() >= 10.0 && bbox.width() <= 0.5 {
                    self.push(
                        bbox.center().x - t / 2.0,
                        bbox.y0,
                        t,
                        bbox.height(),
                        color,
                    );
                }
            }
            DrawMode::Fill(_) | DrawMode::FillAndStroke(..) => {
                let area = bbox.width() * bbox.height();
                if color.luma() > 250.0
                    || area > 0.9 * self.page_area
                    || !is_rect(&path, bbox)
                {
                    return;
                }
                if bbox.width() >= 0.5 && bbox.height() >= 0.2 {
                    self.push(bbox.x0, bbox.y0, bbox.width(), bbox.height(), color);
                }
            }
            DrawMode::Invisible => {}
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {
    }
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

impl RuleCollector {
    fn push(&mut self, x: f64, y: f64, width: f64, height: f64, color: Rgb) {
        self.rules.push(Rule {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
            color,
        });
    }
}

/// Whether every point of the path lies on the edges of its bounding box
/// (a plain, axis-aligned rectangle rather than an icon or a glyph-like shape).
fn is_rect(path: &BezPath, bbox: KRect) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() < 0.05;
    let mut points = 0;
    for el in path.elements() {
        let pts: &[KPoint] = match el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => std::slice::from_ref(p),
            PathEl::ClosePath => &[],
            _ => return false,
        };
        for p in pts {
            points += 1;
            if !(near(p.x, bbox.x0) || near(p.x, bbox.x1))
                || !(near(p.y, bbox.y0) || near(p.y, bbox.y1))
            {
                return false;
            }
        }
    }
    (4..=6).contains(&points)
}

/// A PostScript font name taken apart: `ABCDEF+SourceSans3-SemiboldIt`
/// becomes family "Source Sans 3", weight 600, italic.
#[derive(Debug, PartialEq)]
pub struct FontName {
    pub family: String,
    pub weight: Option<u16>,
    pub italic: bool,
}

impl FontName {
    pub fn parse(raw: &str) -> Self {
        let mut name = raw.trim();
        // Subset tag: six capitals and a plus sign.
        if name.len() > 7
            && name.as_bytes()[6] == b'+'
            && name[..6].bytes().all(|b| b.is_ascii_uppercase())
        {
            name = &name[7..];
        }
        for suffix in ["-Identity-H", "-Identity-V"] {
            name = name.strip_suffix(suffix).unwrap_or(name);
        }
        let (family, style) = match name.find(['-', ',']) {
            Some(i) => (&name[..i], &name[i + 1..]),
            None => (name, ""),
        };
        let style_lc = style.to_ascii_lowercase();
        let family_lc = family.to_ascii_lowercase();

        let weight = WEIGHTS
            .iter()
            .find(|(k, _)| style_lc.contains(k))
            .or_else(|| WEIGHTS.iter().find(|(k, _)| family_lc.ends_with(k)))
            .map(|&(_, w)| w)
            .or_else(|| {
                (style_lc.contains("regular")
                    || style_lc.contains("roman")
                    || style_lc == "book")
                    .then_some(400)
            });
        let italic = ["italic", "oblique"]
            .iter()
            .any(|k| style_lc.contains(k) || family_lc.ends_with(k))
            || style_lc == "it"
            || style_lc.ends_with("it") && !style_lc.ends_with("lit");

        Self { family: human_family(family), weight, italic }
    }
}

const WEIGHTS: &[(&str, u16)] = &[
    ("thin", 100),
    ("hairline", 100),
    ("extralight", 200),
    ("ultralight", 200),
    ("semibold", 600),
    ("demibold", 600),
    ("demi", 600),
    ("extrabold", 800),
    ("ultrabold", 800),
    ("black", 900),
    ("heavy", 900),
    ("bold", 700),
    ("medium", 500),
    ("light", 300),
];

/// Turns a PostScript family name into the family name fonts are installed
/// under: `TimesNewRomanPSMT` → "Times New Roman", `SourceSans3` → "Source Sans 3".
fn human_family(ps: &str) -> String {
    const KNOWN: &[(&str, &str)] = &[
        ("TimesNewRoman", "Times New Roman"),
        ("Times", "Times New Roman"),
        ("Arial", "Arial"),
        ("Helvetica", "Helvetica"),
        ("CourierNew", "Courier New"),
        ("Courier", "Courier New"),
        ("DejaVuSansMono", "DejaVu Sans Mono"),
        ("DejaVuSans", "DejaVu Sans"),
        ("DejaVuSerif", "DejaVu Serif"),
        ("NewCM10", "New Computer Modern"),
        ("NewCMMath", "New Computer Modern Math"),
        ("CMUSerif", "CMU Serif"),
        ("IBMPlexSans", "IBM Plex Sans"),
        ("IBMPlexSerif", "IBM Plex Serif"),
        ("IBMPlexMono", "IBM Plex Mono"),
        ("PTSans", "PT Sans"),
        ("PTSerif", "PT Serif"),
        ("Calibri", "Calibri"),
        ("Cambria", "Cambria"),
        ("SegoeUI", "Segoe UI"),
    ];
    let mut base = ps;
    for suffix in ["PSMT", "MT", "PS"] {
        if let Some(b) = base.strip_suffix(suffix)
            && b.len() > 2
        {
            base = b;
            break;
        }
    }
    for (k, v) in KNOWN {
        if base.eq_ignore_ascii_case(k) {
            return (*v).to_string();
        }
    }
    if base.starts_with("CMR")
        || base.starts_with("CMBX")
        || base.starts_with("CMTI")
        || base.starts_with("LMRoman")
    {
        return "New Computer Modern".into();
    }

    // Split CamelCase and trailing digits: "SourceSansPro" → "Source Sans Pro".
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (c.is_uppercase() && prev.is_lowercase())
                || (c.is_uppercase() && prev.is_uppercase() && next_lower)
                || (c.is_ascii_digit() && prev.is_alphabetic());
            if boundary && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push(if c == '_' { ' ' } else { c });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_names() {
        let f = FontName::parse("EGAQVN+LibertinusSerif-Bold-Identity-H");
        assert_eq!(
            f,
            FontName {
                family: "Libertinus Serif".into(),
                weight: Some(700),
                italic: false
            }
        );
        let f = FontName::parse("ABCDEF+SourceSans3-SemiboldIt");
        assert_eq!(
            f,
            FontName {
                family: "Source Sans 3".into(),
                weight: Some(600),
                italic: true
            }
        );
        assert_eq!(FontName::parse("TimesNewRomanPSMT").family, "Times New Roman");
        assert_eq!(FontName::parse("Arial-BoldItalicMT").weight, Some(700));
        assert!(FontName::parse("Arial-BoldItalicMT").italic);
        assert_eq!(FontName::parse("IBMPlexSans-Light").family, "IBM Plex Sans");
        assert!(FontName::parse("Helvetica-Oblique").italic);
    }
}
