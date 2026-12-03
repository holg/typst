//! Style measurements from pixels, for text that only exists as an image.
//!
//! OCR tells us *what* a line says and roughly *where* it is. Everything else
//! is measured from the glyph shapes inside the line's box:
//!
//! - **size**: height of the tall letters (b, d, h, k, l, capitals, digits)
//!   above the baseline, or the x-height when a line has no tall letters;
//! - **weight**: average stroke width, `2 · ink area / ink outline`, relative
//!   to the font size (decided later, relative to the document's body text);
//! - **italic**: the shear angle that makes vertical strokes line up best;
//! - **colour**: the mean of the darkest ink pixels (edges are anti-aliased).

use crate::model::{Rgb, Rule, Span};
use crate::raster::Raster;

/// Height of tall glyphs (ascenders, capitals, digits) as a fraction of the
/// font size. Typical text faces lie between 0.66 and 0.75.
pub const TALL: f32 = 0.70;
/// x-height as a fraction of the font size (typically 0.43–0.53).
pub const X_HEIGHT: f32 = 0.48;

/// The binarised contents of a text line's box.
struct Crop {
    x0: usize,
    y0: usize,
    w: usize,
    ink: Vec<bool>,
    /// Ink rows of the line itself (neighbouring lines are cut off).
    top: usize,
    bottom: usize,
    /// First row below the x-height band.
    baseline: usize,
    /// Top row of the dense band (x-height for lowercase text, cap height otherwise).
    band_top: usize,
}

impl Crop {
    fn new(r: &Raster, rect: [f32; 4]) -> Option<Self> {
        let x0 = rect[0].max(0.0) as usize;
        let y0 = rect[1].max(0.0) as usize;
        let x1 = (rect[2].ceil() as usize).min(r.width);
        let y1 = (rect[3].ceil() as usize).min(r.height);
        if x1 < x0 + 4 || y1 < y0 + 4 {
            return None;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut luma = Vec::with_capacity(w * h);
        for y in y0..y1 {
            for x in x0..x1 {
                luma.push(r.luma(x, y));
            }
        }
        let t = otsu(&luma);
        let mean = luma.iter().map(|&l| l as f32).sum::<f32>() / luma.len() as f32;
        let dark_text = mean > t as f32;
        let ink: Vec<bool> =
            luma.iter().map(|&l| if dark_text { l <= t } else { l > t }).collect();

        let rows: Vec<usize> = (0..h)
            .map(|y| ink[y * w..(y + 1) * w].iter().filter(|&&b| b).count())
            .collect();
        let (peak, &pmax) = rows.iter().enumerate().max_by_key(|(_, c)| **c)?;
        if pmax == 0 {
            return None;
        }

        // The line's own rows: grow from the densest row, bridging small gaps
        // (i-dots, umlauts), but stop at the gap before a neighbouring line.
        let max_gap = ((h as f32 * 0.08) as usize).max(2);
        let grow = |range: &mut dyn Iterator<Item = usize>| {
            let mut last = peak;
            let mut gap = 0;
            for y in range {
                if rows[y] > 0 {
                    last = y;
                    gap = 0;
                } else {
                    gap += 1;
                    if gap > max_gap {
                        break;
                    }
                }
            }
            last
        };
        let top = grow(&mut (0..peak).rev());
        let bottom = grow(&mut (peak + 1..h));

        // The baseline is where the ink density drops most sharply in the
        // lower part of the line (only descenders continue below it), and
        // the x-height (or cap height) where it rises most sharply above.
        // The densest row itself is unreliable: in serif faces it is the row
        // of serifs on the baseline.
        let row = |y: usize| rows.get(y).copied().unwrap_or(0) as i64;
        let lower = top + (bottom - top) / 3;
        let baseline = (lower..=bottom)
            .max_by_key(|&y| row(y) - row(y + 1))
            .unwrap_or(bottom)
            + 1;
        // Search only the upper three quarters: the x-height lies well above
        // the baseline, while the serif row on the baseline jumps just as much.
        let upper = (top + (baseline.saturating_sub(top)) * 3 / 4).max(top + 1);
        let band_top = (top..upper)
            .max_by_key(|&y| row(y + 1) - row(y))
            .map_or(top, |y| y + 1);

        Some(Self { x0, y0, w, ink, top, bottom, baseline, band_top })
    }

    fn at(&self, x: usize, y: usize) -> bool {
        self.ink[y * self.w + x]
    }

    /// Ink count per column over the line's rows.
    fn columns(&self) -> Vec<usize> {
        (0..self.w)
            .map(|x| (self.top..=self.bottom).filter(|&y| self.at(x, y)).count())
            .collect()
    }

    /// Font size in pixels.
    fn size(&self, text: &str) -> f32 {
        let band = (self.baseline - self.band_top) as f32;
        let has_lower = text.chars().any(|c| "acemnorsuvwxz".contains(c));
        if !has_lower {
            // Capitals and digits only: the ink above the baseline is the cap height.
            return (self.baseline - self.top) as f32 / TALL;
        }
        // Columns whose top rises clearly above the x-height are tall glyphs.
        let mut tall: Vec<f32> = (0..self.w)
            .filter_map(|x| (self.top..self.baseline).find(|&y| self.at(x, y)))
            .map(|y| (self.baseline - y) as f32)
            .filter(|&hgt| hgt > 1.3 * band)
            .collect();
        let has_tall = text
            .chars()
            .any(|c| c.is_uppercase() || c.is_ascii_digit() || "bdfhklt".contains(c));
        // Calibrated on 14 text faces (scanned at 200 dpi): the height of
        // tall glyphs estimates the size within ~4%, the x-height within ~7%.
        if has_tall && tall.len() >= 3 {
            median(&mut tall) / TALL
        } else {
            band / X_HEIGHT
        }
    }

    /// Stroke width in pixels over the columns `xs`.
    fn stroke(&self, xs: std::ops::Range<usize>) -> Option<f32> {
        let (mut area, mut outline) = (0_usize, 0_usize);
        let (y0, y1) = (self.top, self.bottom);
        for y in y0..=y1 {
            for x in xs.clone() {
                if !self.at(x, y) {
                    continue;
                }
                area += 1;
                let edge = x == 0
                    || x + 1 >= self.w
                    || y == 0
                    || !self.at(x - 1, y)
                    || !self.at(x + 1, y)
                    || !self.at(x, y - 1)
                    || (y + 1 < self.ink.len() / self.w && !self.at(x, y + 1));
                if edge {
                    outline += 1;
                }
            }
        }
        (outline > 0).then(|| 2.0 * area as f32 / outline as f32)
    }

    /// Whether the glyphs over `xs` lean to the right.
    fn italic(&self, xs: std::ops::Range<usize>) -> bool {
        // Upright text always scores best at 0°; italics and obliques
        // (6–16° in the calibration set) score 4–33% higher when sheared.
        let (deg, gain) = self.slant(xs);
        deg >= 6 && gain > 1.03
    }

    /// The shear angle (degrees) that lines up vertical strokes best, and how
    /// much sharper the column profile gets compared with upright.
    fn slant(&self, xs: std::ops::Range<usize>) -> (i32, f64) {
        let h = self.bottom - self.top + 1;
        let score = |deg: f32| {
            let t = libm::tanf(deg.to_radians());
            let mut hist = vec![0_u32; self.w + h + 2];
            for y in self.top..=self.bottom.min(self.baseline) {
                let shift =
                    ((self.baseline.saturating_sub(y)) as f32 * t).round() as usize;
                for x in xs.clone() {
                    if self.at(x, y) {
                        hist[x + h - shift.min(h)] += 1;
                    }
                }
            }
            hist.iter().map(|&c| f64::from(c) * f64::from(c)).sum::<f64>()
        };
        let upright = score(0.0);
        let (best_deg, best) = (4..=20)
            .step_by(2)
            .map(|d| (d, score(d as f32)))
            .fold((0, upright), |a, b| if b.1 > a.1 { b } else { a });
        (best_deg, if upright > 0.0 { best / upright } else { 1.0 })
    }

    /// Mean colour of the darkest third of the ink pixels over `xs`.
    fn color(&self, r: &Raster, xs: std::ops::Range<usize>) -> Rgb {
        let mut px: Vec<(u8, [u8; 3])> = Vec::new();
        for y in self.top..=self.bottom {
            for x in xs.clone() {
                if self.at(x, y) {
                    let (gx, gy) = (self.x0 + x, self.y0 + y);
                    px.push((r.luma(gx, gy), r.pixel(gx, gy)));
                }
            }
        }
        if px.is_empty() {
            return Rgb::BLACK;
        }
        px.sort_by_key(|p| p.0);
        let n = (px.len() / 3).max(1);
        let mut sum = [0_u32; 3];
        for (_, c) in &px[..n] {
            for i in 0..3 {
                sum[i] += c[i] as u32;
            }
        }
        Rgb(
            (sum[0] / n as u32) as u8,
            (sum[1] / n as u32) as u8,
            (sum[2] / n as u32) as u8,
        )
    }
}

/// Measures one recognised text line. Returns one span per word when the
/// word gaps can be matched to the recognised words (so a bold label inside a
/// sentence keeps its own style), otherwise a single span for the line.
pub fn measure_line(
    r: &Raster,
    rect: [f32; 4],
    text: &str,
    conf: f32,
) -> Option<Vec<Span>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let crop = Crop::new(r, rect)?;
    let size_px = crop.size(text);
    if !(size_px.is_finite() && size_px > 2.0) {
        return None;
    }
    let to_pt = |px: f32| px / r.scale;
    let baseline = to_pt((crop.y0 + crop.baseline) as f32);
    let size = to_pt(size_px);

    let cols = crop.columns();
    let words: Vec<&str> = text.split_whitespace().collect();
    let segments = [0.25, 0.2, 0.3, 0.17, 0.35, 0.42]
        .iter()
        .map(|f| segments(&cols, (f * size_px).max(2.0) as usize))
        .find(|s| s.len() == words.len())
        .unwrap_or_else(|| {
            let all = segments(&cols, usize::MAX);
            vec![(all.first().map_or(0, |s| s.0), all.last().map_or(crop.w, |s| s.1))]
        });
    let per_word = segments.len() == words.len() && words.len() > 1;

    let line_italic = crop.italic(0..crop.w);
    let mut spans = Vec::new();
    for (i, &(a, b)) in segments.iter().enumerate() {
        let word = if per_word { words[i].to_string() } else { text.to_string() };
        let chars = word.chars().count();
        let stroke = crop.stroke(a..b).map(|s| s / size_px);
        let italic =
            if chars >= 4 || !per_word { crop.italic(a..b) } else { line_italic };
        let last = i + 1 == segments.len();
        spans.push(Span {
            text: if last { word } else { word + " " },
            x: to_pt((crop.x0 + a) as f32),
            width: to_pt((b - a) as f32),
            baseline,
            size,
            font: None,
            weight: 400,
            italic,
            color: crop.color(r, a..b),
            stroke,
            conf,
        });
    }
    Some(spans)
}

/// Splits columns into ink segments separated by at least `min_gap` empty columns.
fn segments(cols: &[usize], min_gap: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    let mut gap = 0;
    for (x, &c) in cols.iter().enumerate() {
        if c > 0 {
            if start.is_none() {
                match out.last_mut() {
                    Some(last) if gap < min_gap => {
                        start = Some(last.0);
                        out.pop();
                    }
                    _ => start = Some(x),
                }
            }
            gap = 0;
        } else if let Some(s) = start.take() {
            out.push((s, x));
            gap = 1;
        } else {
            gap += 1;
        }
    }
    if let Some(s) = start {
        out.push((s, cols.len()));
    }
    out
}

/// Finds horizontal rules and bars: long runs of dark pixels that are not text.
pub fn detect_rules(r: &Raster) -> Vec<Rule> {
    let min_len = (r.width as f32 * 0.12) as usize;
    let mut runs: Vec<(usize, usize, usize)> = Vec::new(); // (row, x0, x1)
    for y in 0..r.height {
        let mut x = 0;
        while x < r.width {
            if r.luma(x, y) < 200 {
                let start = x;
                while x < r.width && r.luma(x, y) < 200 {
                    x += 1;
                }
                if x - start >= min_len {
                    runs.push((y, start, x));
                }
            }
            x += 1;
        }
    }

    // Stack runs on consecutive rows into rectangles.
    let mut rects: Vec<(usize, usize, usize, usize)> = Vec::new(); // (y0, y1, x0, x1)
    for (y, a, b) in runs {
        match rects.iter_mut().find(|q| q.1 + 1 >= y && a < q.3 && b > q.2) {
            Some(q) => {
                q.1 = y;
                q.2 = q.2.min(a);
                q.3 = q.3.max(b);
            }
            None => rects.push((y, y, a, b)),
        }
    }

    let max_thickness = 20.0 * r.scale;
    rects
        .into_iter()
        .filter(|q| ((q.1 - q.0 + 1) as f32) <= max_thickness)
        .map(|(y0, y1, x0, x1)| {
            let (mut sum, mut n) = ([0_u64; 3], 0_u64);
            for y in y0..=y1 {
                for x in (x0..x1).step_by(4) {
                    let p = r.pixel(x, y);
                    for i in 0..3 {
                        sum[i] += p[i] as u64;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            Rule {
                x: x0 as f32 / r.scale,
                y: y0 as f32 / r.scale,
                width: (x1 - x0) as f32 / r.scale,
                height: (y1 - y0 + 1) as f32 / r.scale,
                color: Rgb((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8),
            }
        })
        .collect()
}

/// Otsu's threshold: the grey level that best separates ink from paper.
fn otsu(values: &[u8]) -> u8 {
    let mut hist = [0_u32; 256];
    for &v in values {
        hist[v as usize] += 1;
    }
    let total = values.len() as f64;
    let sum: f64 = hist.iter().enumerate().map(|(i, &c)| i as f64 * c as f64).sum();
    let (mut sum_b, mut w_b, mut best, mut threshold) = (0.0, 0.0, 0.0, 128_u8);
    for (t, &c) in hist.iter().enumerate() {
        w_b += c as f64;
        if w_b == 0.0 {
            continue;
        }
        let w_f = total - w_b;
        if w_f == 0.0 {
            break;
        }
        sum_b += t as f64 * c as f64;
        let m_b = sum_b / w_b;
        let m_f = (sum - sum_b) / w_f;
        let between = w_b * w_f * (m_b - m_f) * (m_b - m_f);
        if between > best {
            best = between;
            threshold = t as u8;
        }
    }
    threshold
}

pub fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}
