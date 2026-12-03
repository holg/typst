//! From extracted pages to a style sheet and a block layout.
//!
//! Typst lines are laid out with a fixed 1em frame (`top-edge: 0.7em`,
//! `bottom-edge: -0.3em`), so all vertical distances measured here translate
//! into Typst lengths without knowing the font's metrics:
//!
//! - baseline-to-baseline distance in a paragraph = `size + leading`
//! - gap between two blocks = `0.3em(above) + spacing + 0.7em(below)`

use std::collections::HashMap;

use serde::Serialize;

use crate::measure::median;
use crate::model::{Line, Origin, Page, Rgb, Rule, Span};

/// Where the top and the bottom of a line's frame sit, in em.
/// 0.7em is close to the cap height of most text faces, so the page margins
/// come out near the values the document was made with.
pub const TOP_EDGE: f32 = 0.7;
pub const BOTTOM_EDGE: f32 = 0.3;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Style {
    pub font: Option<String>,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub color: Rgb,
}

type StyleKey = (Option<String>, i32, u16, bool, Rgb);

impl Style {
    fn of(s: &Span) -> Self {
        Self {
            font: s.font.clone(),
            size: s.size,
            weight: s.weight,
            italic: s.italic,
            color: s.color,
        }
    }

    fn key(&self) -> StyleKey {
        (
            self.font.clone(),
            (self.size * 100.0).round() as i32,
            self.weight,
            self.italic,
            self.color,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Role {
    Body,
    Heading(u8),
    Inline,
}

#[derive(Debug, Clone, Serialize)]
pub struct StyleInfo {
    pub name: String,
    pub style: Style,
    pub chars: usize,
    pub sample: String,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Align {
    /// Left-aligned or justified, whichever the document uses (a short
    /// paragraph does not tell the two apart).
    Start,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    ListItem,
}

#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub text: String,
    pub style: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockLine {
    pub runs: Vec<Run>,
    pub left: f32,
    pub right: f32,
    pub baseline: f32,
    pub size: f32,
    /// Whether the line ends with a forced line break (otherwise it wraps).
    pub hard_break: bool,
}

impl BlockLine {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }

    /// Width of the first word, estimated from the share of characters.
    pub fn first_word_width(&self) -> f32 {
        let text = self.text();
        let total = text.chars().count().max(1) as f32;
        let first =
            text.split_whitespace().next().map_or(0, |w| w.chars().count()) as f32;
        (self.right - self.left) * first / total
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub kind: BlockKind,
    pub align: Align,
    pub lines: Vec<BlockLine>,
    pub left: f32,
    pub right: f32,
    /// Dominant font size.
    pub size: f32,
    /// Distance between lines beyond the 1em frame, if the block has several lines.
    pub leading: Option<f32>,
    /// Dominant style.
    pub style: usize,
    /// List marker, for list items.
    pub marker: Option<String>,
    /// Left edge of the item text, for list items.
    pub text_left: f32,
}

impl Block {
    pub fn first_baseline(&self) -> f32 {
        self.lines[0].baseline
    }

    pub fn last_baseline(&self) -> f32 {
        self.lines[self.lines.len() - 1].baseline
    }

    /// Top of the first line's frame.
    pub fn top(&self) -> f32 {
        self.first_baseline() - TOP_EDGE * self.lines[0].size
    }

    /// Bottom of the last line's frame.
    pub fn bottom(&self) -> f32 {
        let last = &self.lines[self.lines.len() - 1];
        last.baseline + BOTTOM_EDGE * last.size
    }

    pub fn chars(&self) -> usize {
        self.lines.iter().map(|l| l.text().chars().count()).sum()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PageLayout {
    pub index: usize,
    pub origin: Origin,
    pub blocks: Vec<Block>,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Margins {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub source: String,
    pub width: f32,
    pub height: f32,
    pub paper: Option<String>,
    pub flipped: bool,
    pub margin: Margins,
    pub styles: Vec<StyleInfo>,
    pub body: usize,
    pub leading: f32,
    pub spacing: f32,
    pub justify: bool,
    pub lang: Option<String>,
    pub list_marker: Option<String>,
    pub pages: Vec<PageLayout>,
    pub warnings: Vec<String>,
}

impl Analysis {
    pub fn body_style(&self) -> &Style {
        &self.styles[self.body].style
    }
}

/// Analyses the extracted pages of a document.
pub fn analyze(mut pages: Vec<Page>, source: &str) -> Analysis {
    let mut warnings = Vec::new();
    normalize_ocr(&mut pages);
    for page in &mut pages {
        for line in &mut page.lines {
            for span in &mut line.spans {
                span.size = (span.size * 100.0).round() / 100.0;
            }
            merge_runs(line);
        }
        page.lines.retain(|l| !l.spans.is_empty());
    }

    // The style table, most used first.
    let mut table: Vec<(Style, usize, String)> = Vec::new();
    let mut lookup: HashMap<StyleKey, usize> = HashMap::new();
    for span in pages.iter().flat_map(|p| &p.lines).flat_map(|l| &l.spans) {
        let style = Style::of(span);
        let idx = *lookup.entry(style.key()).or_insert_with(|| {
            table.push((style.clone(), 0, String::new()));
            table.len() - 1
        });
        table[idx].1 += span.text.chars().filter(|c| !c.is_whitespace()).count();
        if table[idx].2.chars().count() < 24
            && span.text.trim().chars().count() > table[idx].2.chars().count()
        {
            table[idx].2 = span.text.trim().chars().take(48).collect();
        }
    }
    if table.is_empty() {
        warnings.push("No text found.".into());
        table.push((
            Style {
                font: None,
                size: 11.0,
                weight: 400,
                italic: false,
                color: Rgb::BLACK,
            },
            0,
            String::new(),
        ));
    }
    let mut order: Vec<usize> = (0..table.len()).collect();
    order.sort_by(|&a, &b| table[b].1.cmp(&table[a].1));
    let mut remap = vec![0; table.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old] = new;
    }
    let mut styles: Vec<StyleInfo> = order
        .iter()
        .map(|&i| StyleInfo {
            name: String::new(),
            style: table[i].0.clone(),
            chars: table[i].1,
            sample: table[i].2.clone(),
            role: Role::Inline,
        })
        .collect();
    let body = 0;
    styles[body].role = Role::Body;
    let style_of = |s: &Span| remap[lookup[&Style::of(s).key()]];

    let (width, height) = pages.first().map_or((595.28, 841.89), |p| (p.width, p.height));
    let mut layouts: Vec<PageLayout> = pages
        .iter()
        .map(|p| PageLayout {
            index: p.index,
            origin: p.origin,
            blocks: build_blocks(&p.lines, &style_of),
            rules: p.rules.clone(),
        })
        .collect();

    // Content box over all pages.
    let all_blocks = || layouts.iter().flat_map(|p| &p.blocks);
    let content_left = all_blocks().map(|b| b.left).fold(f32::MAX, f32::min);
    let content_right = all_blocks().map(|b| b.right).fold(0.0, f32::max);
    let (content_left, content_right) = if content_left < content_right {
        (content_left, content_right)
    } else {
        (72.0, width - 72.0)
    };

    for page in &mut layouts {
        for block in &mut page.blocks {
            block.align = alignment(block, content_left, content_right);
            mark_breaks(block);
        }
    }
    detect_headings(&mut layouts, &mut styles, body);
    name_styles(&mut styles, body);

    let body_size = styles[body].style.size;
    let margin = margins(&layouts, width, height, content_left, content_right);

    // Body paragraph settings.
    let mut leadings: Vec<f32> = all_blocks_of(&layouts)
        .filter(|b| b.style == body && b.kind == BlockKind::Paragraph)
        .filter_map(|b| b.leading)
        .collect();
    let leading = if leadings.is_empty() {
        0.3 * body_size
    } else {
        median(&mut leadings).max(0.0)
    };
    let mut gaps: Vec<f32> = Vec::new();
    for page in &layouts {
        for pair in page.blocks.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if a.style == body
                && b.style == body
                && a.kind == BlockKind::Paragraph
                && b.kind == BlockKind::Paragraph
            {
                let gap = b.top() - a.bottom();
                if gap > 0.0 && gap < 4.0 * body_size {
                    gaps.push(gap);
                }
            }
        }
    }
    let spacing =
        if gaps.is_empty() { leading.max(0.5 * body_size) } else { median(&mut gaps) };
    let (justified, ragged) = all_blocks_of(&layouts)
        .filter(|b| b.lines.len() > 2 && b.style == body)
        .fold((0, 0), |(j, r), b| match b.align {
            Align::Justify => (j + b.lines.len(), r),
            Align::Left => (j, r + b.lines.len()),
            _ => (j, r),
        });

    let mut marker_counts: HashMap<String, usize> = HashMap::new();
    for b in all_blocks_of(&layouts) {
        if let Some(m) = &b.marker {
            *marker_counts.entry(m.clone()).or_default() += 1;
        }
    }
    let list_marker = marker_counts.into_iter().max_by_key(|(_, n)| *n).map(|(m, _)| m);

    let text: String = all_blocks_of(&layouts)
        .flat_map(|b| &b.lines)
        .map(|l| l.text() + " ")
        .collect();
    let (paper, flipped) = paper_size(width, height);

    if pages.iter().any(|p| p.origin == Origin::Ocr) {
        warnings.push(
            "Some pages were recognised with OCR: font families are unknown and sizes, weights and colours are measured from pixels."
                .into(),
        );
    }

    Analysis {
        source: source.to_string(),
        width,
        height,
        paper,
        flipped,
        margin,
        styles,
        body,
        leading,
        spacing,
        justify: justified > ragged,
        lang: detect_lang(&text).map(String::from),
        list_marker,
        pages: layouts,
        warnings,
    }
}

fn all_blocks_of(layouts: &[PageLayout]) -> impl Iterator<Item = &Block> {
    layouts.iter().flat_map(|p| &p.blocks)
}

/// OCR measurements are noisy: decide bold relative to the body text, snap
/// sizes to clusters and half points, and pull colours together.
pub fn normalize_ocr(pages: &mut [Page]) {
    let ocr_spans = || {
        pages
            .iter()
            .flat_map(|p| &p.lines)
            .flat_map(|l| &l.spans)
            .filter(|s| s.stroke.is_some())
    };
    let weighted: Vec<(f32, usize)> = ocr_spans()
        .map(|s| (s.stroke.unwrap_or(0.0), s.text.trim().chars().count()))
        .collect();
    if weighted.is_empty() {
        return;
    }
    let reference = weighted_median(weighted);

    // Size clusters, seeded by the most used sizes.
    let mut by_size: Vec<(f32, usize)> =
        ocr_spans().map(|s| (s.size, s.text.trim().chars().count())).collect();
    by_size.sort_by_key(|s| std::cmp::Reverse(s.1));
    let mut clusters: Vec<(f32, f32)> = Vec::new(); // (weighted sum, weight)
    for (size, n) in by_size {
        let n = n.max(1) as f32;
        match clusters
            .iter_mut()
            .find(|c| ((size - c.0 / c.1) / (c.0 / c.1)).abs() < 0.08)
        {
            Some(c) => {
                c.0 += size * n;
                c.1 += n;
            }
            None => clusters.push((size * n, n)),
        }
    }
    let snap_size = |size: f32| {
        let center = clusters
            .iter()
            .map(|c| c.0 / c.1)
            .min_by(|a, b| (a - size).abs().total_cmp(&(b - size).abs()))
            .unwrap_or(size);
        (center * 2.0).round() / 2.0
    };

    // Colour clusters.
    let mut colors: Vec<(Rgb, usize)> = ocr_spans()
        .map(|s| (s.color, s.text.trim().chars().count()))
        .collect();
    colors.sort_by_key(|c| std::cmp::Reverse(c.1));
    let mut palette: Vec<([f32; 3], f32)> = Vec::new();
    for (c, n) in colors {
        let n = n.max(1) as f32;
        let rgb = [c.0 as f32, c.1 as f32, c.2 as f32];
        match palette.iter_mut().find(|p| {
            let m = [p.0[0] / p.1, p.0[1] / p.1, p.0[2] / p.1];
            let sq = |v: f32| v * v;
            (sq(m[0] - rgb[0]) + sq(m[1] - rgb[1]) + sq(m[2] - rgb[2])).sqrt() < 45.0
        }) {
            Some(p) => {
                for i in 0..3 {
                    p.0[i] += rgb[i] * n;
                }
                p.1 += n;
            }
            None => palette.push(([rgb[0] * n, rgb[1] * n, rgb[2] * n], n)),
        }
    }
    let palette: Vec<Rgb> = palette
        .iter()
        .map(|(s, n)| {
            let c = Rgb((s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8);
            if c.luma() < 75.0 && c.chroma() < 40 {
                Rgb::BLACK
            } else if c.chroma() < 14 {
                let g = c.luma().round() as u8;
                Rgb(g, g, g)
            } else {
                c
            }
        })
        .collect();
    let raw_palette: Vec<Rgb> = palette.clone();
    let snap_color = |c: Rgb| {
        // Nearest cluster by its unsnapped centre would be ideal; the snapped
        // colours are close enough for picking the nearest.
        *raw_palette
            .iter()
            .min_by(|a, b| a.dist(c).total_cmp(&b.dist(c)))
            .unwrap_or(&c)
    };

    for page in pages.iter_mut() {
        for span in page.lines.iter_mut().flat_map(|l| &mut l.spans) {
            if let Some(stroke) = span.stroke {
                // Bold strokes are 1.23–1.87× the regular ones of the same face.
                span.weight = if stroke > 1.18 * reference { 700 } else { 400 };
                span.size = snap_size(span.size);
                span.color = snap_color(span.color);
            }
        }
    }
}

fn weighted_median(mut v: Vec<(f32, usize)>) -> f32 {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: usize = v.iter().map(|x| x.1.max(1)).sum();
    let mut acc = 0;
    for (value, n) in &v {
        acc += n.max(&1);
        if acc * 2 >= total {
            return *value;
        }
    }
    v.last().map_or(0.0, |x| x.0)
}

/// Joins neighbouring spans that share a style.
fn merge_runs(line: &mut Line) {
    let mut out: Vec<Span> = Vec::new();
    for span in line.spans.drain(..) {
        if let Some(prev) = out.last_mut()
            && Style::of(prev) == Style::of(&span)
        {
            prev.text.push_str(&span.text);
            prev.width = span.right() - prev.x;
            continue;
        }
        out.push(span);
    }
    line.spans = out;
}

const BULLETS: &[char] =
    &['•', '●', '▪', '■', '◦', '‣', '·', '–', '-', '*', '►', '▸', '➢', '○', '✓'];

/// The list marker a line starts with, and where the item text begins.
fn bullet(line: &Line) -> Option<(String, f32)> {
    let first = line.spans.first()?;
    let t = first.text.trim_start();
    let c = t.chars().next()?;
    if !BULLETS.contains(&c) {
        return None;
    }
    let rest = &t[c.len_utf8()..];
    if rest.trim().is_empty() && line.spans.len() > 1 {
        return Some((c.to_string(), line.spans[1].x));
    }
    if !rest.starts_with(char::is_whitespace) || rest.trim().is_empty() {
        return None;
    }
    let total = first.text.chars().count().max(1) as f32;
    let skip = (first.text.chars().count() - rest.trim_start().chars().count()) as f32;
    Some((c.to_string(), first.x + first.width * skip / total))
}

/// Groups lines into blocks (paragraphs, headings, list items).
fn build_blocks(lines: &[Line], style_of: &dyn Fn(&Span) -> usize) -> Vec<Block> {
    struct Acc<'a> {
        lines: Vec<&'a Line>,
        left: f32,
        right: f32,
        marker: Option<(String, f32)>,
    }

    let single_style = |l: &Line| (l.spans.len() == 1).then(|| style_of(&l.spans[0]));

    let mut accs: Vec<Acc> = Vec::new();
    for line in lines {
        let marker = bullet(line);
        let mut best: Option<(usize, f32)> = None;
        if marker.is_none() {
            for (i, acc) in accs.iter().enumerate() {
                let last = acc.lines[acc.lines.len() - 1];
                let dy = line.baseline() - last.baseline();
                let s = line.size().max(last.size());
                if dy < 0.5 * s || dy > 1.75 * s {
                    continue;
                }
                if acc.lines.len() >= 2 {
                    let g = last.baseline() - acc.lines[acc.lines.len() - 2].baseline();
                    if (dy - g).abs() > 0.3 * s {
                        continue;
                    }
                }
                let ratio = line.size() / last.size();
                if !(0.87..=1.15).contains(&ratio) {
                    continue;
                }
                let overlap = line.right().min(acc.right) - line.left().max(acc.left);
                if overlap < 0.3 * line.width().min(acc.right - acc.left) {
                    continue;
                }
                if let Some((_, text_left)) = &acc.marker
                    && (line.left() - text_left).abs() > s
                {
                    continue;
                }
                // A line in one style below a line in another (a heading above
                // its text) starts a new block.
                if let (Some(a), Some(b)) = (single_style(last), single_style(line))
                    && a != b
                    && acc.marker.is_none()
                {
                    continue;
                }
                if best.is_none_or(|(_, d)| dy < d) {
                    best = Some((i, dy));
                }
            }
        }
        match best {
            Some((i, _)) => {
                let acc = &mut accs[i];
                acc.lines.push(line);
                acc.left = acc.left.min(line.left());
                acc.right = acc.right.max(line.right());
            }
            None => accs.push(Acc {
                lines: vec![line],
                left: line.left(),
                right: line.right(),
                marker,
            }),
        }
    }

    let mut blocks: Vec<Block> = accs
        .into_iter()
        .map(|acc| {
            let mut lines: Vec<BlockLine> = acc
                .lines
                .iter()
                .map(|l| {
                    let mut runs: Vec<Run> = Vec::new();
                    for s in &l.spans {
                        let style = style_of(s);
                        match runs.last_mut() {
                            Some(r) if r.style == style => r.text.push_str(&s.text),
                            _ => runs.push(Run { text: s.text.clone(), style }),
                        }
                    }
                    BlockLine {
                        runs,
                        left: l.left(),
                        right: l.right(),
                        baseline: l.baseline(),
                        size: l.size(),
                        hard_break: false,
                    }
                })
                .collect();

            // Strip the list marker from the item text.
            if let Some((m, _)) = &acc.marker
                && let Some(first) = lines.first_mut().and_then(|l| l.runs.first_mut())
            {
                let t = first.text.trim_start();
                first.text = t[m.len()..].trim_start().to_string();
                lines[0].runs.retain(|r| !r.text.is_empty());
            }

            let mut chars: HashMap<usize, usize> = HashMap::new();
            let mut sizes: Vec<(f32, usize)> = Vec::new();
            for l in &lines {
                for r in &l.runs {
                    *chars.entry(r.style).or_default() += r.text.chars().count();
                }
                sizes.push((l.size, l.text().chars().count()));
            }
            let style = chars.iter().max_by_key(|(_, n)| **n).map_or(0, |(s, _)| *s);
            let size = sizes.iter().max_by_key(|s| s.1).map_or(10.0, |s| s.0);
            let mut gaps: Vec<f32> =
                lines.windows(2).map(|w| w[1].baseline - w[0].baseline).collect();
            let leading = (!gaps.is_empty()).then(|| median(&mut gaps) - size);
            Block {
                kind: if acc.marker.is_some() {
                    BlockKind::ListItem
                } else {
                    BlockKind::Paragraph
                },
                align: Align::Left,
                left: acc.left,
                right: acc.right,
                size,
                leading,
                style,
                text_left: acc.marker.as_ref().map_or(acc.left, |m| m.1),
                marker: acc.marker.map(|m| m.0),
                lines,
            }
        })
        .filter(|b| b.lines.iter().any(|l| !l.runs.is_empty()))
        .collect();

    blocks.sort_by(|a, b| {
        a.first_baseline()
            .total_cmp(&b.first_baseline())
            .then(a.left.total_cmp(&b.left))
    });
    blocks
}

fn alignment(b: &Block, content_left: f32, content_right: f32) -> Align {
    let tol = 0.2 * b.size + 1.0;
    let content_width = content_right - content_left;
    let n = b.lines.len();
    if n == 1 {
        let l = &b.lines[0];
        if (l.right - content_right).abs() < tol
            && l.left - content_left > 0.25 * content_width
        {
            return Align::Right;
        }
        let center = (l.left + l.right) / 2.0;
        if (center - (content_left + content_right) / 2.0).abs() < tol
            && l.left - content_left > 0.1 * content_width
        {
            return Align::Center;
        }
        return Align::Left;
    }
    let body_lines =
        if b.kind == BlockKind::ListItem { &b.lines[1..] } else { &*b.lines };
    let lefts_equal =
        body_lines.iter().all(|l| (l.left - body_lines[0].left).abs() < tol);
    let rights_equal_but_last =
        b.lines[..n - 1].iter().all(|l| (l.right - b.right).abs() < tol);
    let rights_equal = b.lines.iter().all(|l| (l.right - b.right).abs() < tol);
    let mid = (b.left + b.right) / 2.0;
    let centers_equal =
        b.lines.iter().all(|l| ((l.left + l.right) / 2.0 - mid).abs() < tol);
    if n == 2 && lefts_equal && b.right - b.left > 0.5 * content_width {
        Align::Start
    } else if lefts_equal
        && rights_equal_but_last
        && b.right - b.left > 0.5 * content_width
    {
        Align::Justify
    } else if rights_equal && !lefts_equal {
        Align::Right
    } else if centers_equal && !lefts_equal {
        Align::Center
    } else {
        Align::Left
    }
}

/// Decides which lines end with a forced line break.
fn mark_breaks(b: &mut Block) {
    let n = b.lines.len();
    let width = b.right - b.left;
    for i in 0..n.saturating_sub(1) {
        let line = &b.lines[i];
        let hard = match b.align {
            Align::Right | Align::Center => true,
            Align::Justify => line.right < b.right - (2.0 * line.size).max(0.05 * width),
            Align::Left | Align::Start => {
                // Would the next line's first word have fitted on this line?
                b.right - line.right > b.lines[i + 1].first_word_width() + 0.3 * line.size
            }
        };
        b.lines[i].hard_break = hard;
    }
}

/// Blocks of one or two short lines in a style that is larger, or bolder,
/// than the body text become headings. Larger styles get lower levels.
fn detect_headings(layouts: &mut [PageLayout], styles: &mut [StyleInfo], body: usize) {
    let body_style = styles[body].style.clone();
    let mut candidates: Vec<usize> = Vec::new();
    let is_heading = |b: &Block, styles: &[StyleInfo]| -> Option<usize> {
        if b.kind != BlockKind::Paragraph || b.lines.len() > 2 || b.style == body {
            return None;
        }
        let total = b.chars();
        let own: usize = b
            .lines
            .iter()
            .flat_map(|l| &l.runs)
            .filter(|r| r.style == b.style)
            .map(|r| r.text.chars().count())
            .sum();
        let text = b.lines.iter().map(|l| l.text()).collect::<String>();
        let text = text.trim();
        if total == 0
            || own * 10 < total * 9
            || total > 90
            || text.ends_with(['.', ',', ';', ':'])
        {
            return None;
        }
        let s = &styles[b.style].style;
        let bigger = s.size >= body_style.size + 0.9;
        let bolder = s.weight >= 600 && body_style.weight < 600 && b.lines.len() == 1;
        (bigger || bolder).then_some(b.style)
    };
    for page in layouts.iter() {
        for b in &page.blocks {
            if let Some(s) = is_heading(b, styles)
                && !candidates.contains(&s)
            {
                candidates.push(s);
            }
        }
    }
    candidates.sort_by(|&a, &b| {
        let (sa, sb) = (&styles[a].style, &styles[b].style);
        sb.size.total_cmp(&sa.size).then(sb.weight.cmp(&sa.weight))
    });
    candidates.truncate(6);
    for (i, &s) in candidates.iter().enumerate() {
        styles[s].role = Role::Heading(i as u8 + 1);
    }
    for page in layouts.iter_mut() {
        for b in &mut page.blocks {
            if let Some(s) = is_heading(b, styles)
                && let Role::Heading(level) = styles[s].role
            {
                b.kind = BlockKind::Heading(level);
            }
        }
    }
}

/// Gives inline styles readable names: `small`, `accent-bold`, `muted-italic`, …
fn name_styles(styles: &mut [StyleInfo], body: usize) {
    let body_style = styles[body].style.clone();
    let mut used: HashMap<String, usize> = HashMap::new();
    for info in styles.iter_mut() {
        let s = &info.style;
        let base = match info.role {
            Role::Body => "body".to_string(),
            Role::Heading(level) => format!("heading-{level}"),
            Role::Inline => {
                let mut parts: Vec<&str> = Vec::new();
                if s.size < body_style.size - 0.25 {
                    parts.push("small");
                } else if s.size > body_style.size + 0.25 {
                    parts.push("large");
                }
                if s.font != body_style.font {
                    let f = s.font.as_deref().unwrap_or("").to_ascii_lowercase();
                    parts.push(
                        if ["mono", "code", "courier", "consol"]
                            .iter()
                            .any(|k| f.contains(k))
                        {
                            "mono"
                        } else {
                            "alt"
                        },
                    );
                }
                if s.color != body_style.color {
                    parts.push(if s.color.chroma() > 40 {
                        "accent"
                    } else if s.color.luma() > body_style.color.luma() {
                        "muted"
                    } else {
                        "dark"
                    });
                }
                if s.weight >= 600 && body_style.weight < 600 {
                    parts.push("bold");
                } else if s.weight + 100 < body_style.weight {
                    parts.push("light");
                }
                if s.italic && !body_style.italic {
                    parts.push("italic");
                } else if !s.italic && body_style.italic {
                    parts.push("upright");
                }
                if parts.is_empty() {
                    parts.push("style");
                }
                parts.join("-")
            }
        };
        let n = used.entry(base.clone()).or_default();
        *n += 1;
        info.name = if *n == 1 { base } else { format!("{base}-{n}") };
    }
}

fn margins(
    layouts: &[PageLayout],
    width: f32,
    height: f32,
    left: f32,
    right: f32,
) -> Margins {
    let blocks = || layouts.iter().filter_map(|p| p.blocks.first().map(|_| p));
    let top = blocks()
        .map(|p| p.blocks.iter().map(|b| b.top()).fold(f32::MAX, f32::min))
        .fold(f32::MAX, f32::min);
    let content_bottom = blocks()
        .map(|p| p.blocks.iter().map(|b| b.bottom()).fold(0.0, f32::max))
        .fold(0.0, f32::max);
    let top = if top == f32::MAX { 72.0 } else { top.max(0.0) };
    let left = left.max(0.0);
    let right = (width - right).max(0.0);
    // A page that is not full does not show its bottom margin: assume it
    // matches the other margins.
    let bottom = (height - content_bottom).min(top.max(left)).max(0.0);
    Margins { left, right, top, bottom }
}

fn paper_size(width: f32, height: f32) -> (Option<String>, bool) {
    const PAPERS: &[(&str, f32, f32)] = &[
        ("a4", 595.28, 841.89),
        ("us-letter", 612.0, 792.0),
        ("us-legal", 612.0, 1008.0),
        ("a5", 419.53, 595.28),
        ("a3", 841.89, 1190.55),
        ("presentation-16-9", 841.89, 473.56),
    ];
    for &(name, w, h) in PAPERS {
        if (width - w).abs() < 2.0 && (height - h).abs() < 2.0 {
            return (Some(name.into()), false);
        }
        if (width - h).abs() < 2.0 && (height - w).abs() < 2.0 {
            return (Some(name.into()), true);
        }
    }
    (None, false)
}

fn detect_lang(text: &str) -> Option<&'static str> {
    const DE: &[&str] = &[
        "und", "der", "die", "das", "ich", "nicht", "mit", "für", "ist", "sie", "auf",
        "den", "von", "zu", "eine", "bei", "wir", "ihre",
    ];
    const EN: &[&str] = &[
        "the", "and", "of", "to", "in", "is", "for", "with", "that", "on", "you", "are",
        "as", "my", "i", "your", "we",
    ];
    let (mut de, mut en) = (0, 0);
    for w in text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
        let w = w.to_lowercase();
        de += DE.contains(&w.as_str()) as usize;
        en += EN.contains(&w.as_str()) as usize;
    }
    if de >= 5 && de > 2 * en {
        Some("de")
    } else if en >= 5 && en > 2 * de {
        Some("en")
    } else {
        None
    }
}
