//! Measures how closely a generated PDF reproduces the original: lines are
//! matched by their text, then positions, sizes, fonts and colours compared.

use serde::Serialize;

use crate::measure::median;
use crate::model::{Line, Page};

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    /// Lines of the original that were found in the generated document.
    pub matched: usize,
    pub total: usize,
    pub pages_original: usize,
    pub pages_generated: usize,
    /// Vertical baseline offset, in points (median and 90th percentile of |dy|).
    pub baseline_median: f32,
    pub baseline_p90: f32,
    /// Horizontal offset of the line start, in points (median of |dx|).
    pub left_median: f32,
    /// Font size difference, in points (median of |ds|).
    pub size_median: f32,
    pub font_mismatches: usize,
    pub color_mismatches: usize,
    pub weight_mismatches: usize,
}

fn key(line: &Line) -> String {
    line.text()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(24)
        .collect()
}

pub fn compare(original: &[Page], generated: &[Page]) -> Comparison {
    let (mut dy, mut dx, mut ds) = (Vec::new(), Vec::new(), Vec::new());
    let (mut fonts, mut colors, mut weights, mut total) = (0, 0, 0, 0);
    for (po, pg) in original.iter().zip(generated) {
        let mut used = vec![false; pg.lines.len()];
        for lo in &po.lines {
            let k = key(lo);
            if k.chars().count() < 3 {
                continue;
            }
            total += 1;
            let found = pg
                .lines
                .iter()
                .enumerate()
                .filter(|(i, lg)| !used[*i] && key(lg) == k)
                .min_by(|a, b| {
                    (a.1.baseline() - lo.baseline())
                        .abs()
                        .total_cmp(&(b.1.baseline() - lo.baseline()).abs())
                });
            let Some((i, lg)) = found else { continue };
            used[i] = true;
            dy.push((lg.baseline() - lo.baseline()).abs());
            dx.push((lg.left() - lo.left()).abs());
            ds.push((lg.size() - lo.size()).abs());
            if let (Some(a), Some(b)) = (lo.dominant(), lg.dominant()) {
                if a.font.is_some() && b.font.is_some() && a.font != b.font {
                    fonts += 1;
                }
                if a.color.dist(b.color) > 30.0 {
                    colors += 1;
                }
                if (a.weight >= 600) != (b.weight >= 600) {
                    weights += 1;
                }
            }
        }
    }
    total += original
        .iter()
        .skip(generated.len())
        .map(|p| p.lines.len())
        .sum::<usize>();
    let matched = dy.len();
    let p90 = {
        dy.sort_by(f32::total_cmp);
        dy.get(dy.len() * 9 / 10).copied().unwrap_or(0.0)
    };
    Comparison {
        matched,
        total,
        pages_original: original.len(),
        pages_generated: generated.len(),
        baseline_median: median(&mut dy),
        baseline_p90: p90,
        left_median: median(&mut dx),
        size_median: median(&mut ds),
        font_mismatches: fonts,
        color_mismatches: colors,
        weight_mismatches: weights,
    }
}
