//! Command-line front end for testing the conversion natively.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use pdf2typst::{Document, Engine, Mode, Ocr, OcrPolicy, Page, analyze, compare, emit};

const USAGE: &str = "\
Usage:
  pdf2typst <input.pdf> [-o out.typ] [--mode flow|fixed] [--ocr auto|always|never]
            [--models DIR] [--engine tract|flex|gpu] [--dpi N] [--json report.json]
  pdf2typst compare <original.pdf> <generated.pdf>
  pdf2typst render <input.pdf> <page> <out.png> [--dpi N]
  pdf2typst ocr-eval <scan.pdf> <original.pdf> [--models DIR] [--engine E] [--batch N] [--dpi N] [--runs N]
            OCR the scan and score its text against the original's text layer

OCR models: DIR (or $PDF2TYPST_MODELS) must hold det.onnx, rec.onnx and dict.txt.
Engines: tract (default); flex and gpu (Burn, features `burn` / `burn-gpu`).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("-h" | "--help") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("compare") => cmd_compare(&args[1..]),
        Some("render") => cmd_render(&args[1..]),
        Some("ocr-eval") => cmd_ocr_eval(&args[1..]),
        Some(_) => cmd_convert(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Options {
    positional: Vec<String>,
    output: Option<PathBuf>,
    mode: Mode,
    policy: OcrPolicy,
    models: Option<PathBuf>,
    dpi: f32,
    json: Option<PathBuf>,
    engine: Engine,
    runs: usize,
    batch: Option<usize>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        positional: Vec::new(),
        output: None,
        mode: Mode::Flow,
        policy: OcrPolicy::Auto,
        models: std::env::var_os("PDF2TYPST_MODELS").map(PathBuf::from),
        dpi: pdf2typst::DEFAULT_DPI,
        json: None,
        engine: Engine::Tract,
        runs: 1,
        batch: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "-o" | "--output" => o.output = Some(value()?.into()),
            "--mode" => o.mode = value()?.parse()?,
            "--ocr" => o.policy = value()?.parse()?,
            "--models" => o.models = Some(value()?.into()),
            "--dpi" => o.dpi = value()?.parse().map_err(|_| "--dpi needs a number")?,
            "--json" => o.json = Some(value()?.into()),
            "--engine" => o.engine = value()?.parse()?,
            "--batch" => {
                o.batch = Some(value()?.parse().map_err(|_| "--batch needs a number")?);
            }
            "--runs" => o.runs = value()?.parse().map_err(|_| "--runs needs a number")?,
            _ if a.starts_with('-') => {
                return Err(format!("unknown option {a}\n\n{USAGE}"));
            }
            _ => o.positional.push(a.clone()),
        }
    }
    Ok(o)
}

fn open(path: &str) -> Result<Document, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    Document::open(bytes)
}

fn load_ocr(dir: &Path, engine: Engine, batch: Option<usize>) -> Result<Ocr, String> {
    let read = |name: &str| {
        std::fs::read(dir.join(name))
            .map_err(|e| format!("{}: {e}", dir.join(name).display()))
    };
    let dict = String::from_utf8(read("dict.txt")?).map_err(|e| e.to_string())?;
    let t = Instant::now();
    let mut ocr =
        Ocr::with_engine(engine, &read("det.onnx")?, &read("rec.onnx")?, &dict)?;
    if let Some(n) = batch {
        ocr.set_rec_batch(n);
    }
    eprintln!("OCR engine {engine:?} loaded in {:.2?}", t.elapsed());
    Ok(ocr)
}

/// One line of timing for an OCR page.
fn timing_line(ocr: &Ocr) -> String {
    let Some(t) = ocr.timing() else { return String::new() };
    let model =
        |m: Option<f64>| m.map(|v| format!(" (model {v:.0})")).unwrap_or_default();
    format!(
        "render {:.0} · det {:.0}{} at {}x{} · crop {:.0} · rec {:.0}{} for {} boxes in {} calls · measure {:.0} ms",
        t.render,
        t.det,
        model(t.det_model),
        t.det_input[0],
        t.det_input[1],
        t.crop,
        t.rec,
        model(t.rec_model),
        t.boxes,
        t.rec_calls,
        t.measure
    )
}

fn cmd_convert(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let [input] = o.positional.as_slice() else { return Err(USAGE.into()) };
    let doc = open(input)?;
    let wants_ocr = match o.policy {
        OcrPolicy::Always => true,
        OcrPolicy::Never => false,
        OcrPolicy::Auto => (0..doc.page_count()).any(|i| doc.needs_ocr(i)),
    };
    let ocr = if wants_ocr {
        let dir = o
            .models
            .as_ref()
            .ok_or("this PDF needs OCR: pass --models DIR or set PDF2TYPST_MODELS")?;
        Some(load_ocr(dir, o.engine, o.batch)?)
    } else {
        None
    };

    let mut pages = Vec::new();
    for i in 0..doc.page_count() {
        let t = Instant::now();
        let page = doc.extract(i, ocr.as_ref(), o.policy, o.dpi)?;
        eprintln!(
            "page {}: {:?}, {} lines, {} rules, {:.2?}",
            i + 1,
            page.origin,
            page.lines.len(),
            page.rules.len(),
            t.elapsed()
        );
        if let Some(ocr) = ocr.as_ref().filter(|_| page.origin == pdf2typst::Origin::Ocr)
        {
            eprintln!("  {}", timing_line(ocr));
        }
        pages.push(page);
    }
    let name = Path::new(input)
        .file_name()
        .map_or(input.clone(), |n| n.to_string_lossy().into_owned());
    let analysis = analyze(pages, &name);
    let typ = emit(&analysis, o.mode);
    match &o.output {
        Some(path) => std::fs::write(path, &typ)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?,
        None => print!("{typ}"),
    }
    if let Some(path) = &o.json {
        let json = serde_json::to_string_pretty(&analysis).map_err(|e| e.to_string())?;
        std::fs::write(path, json)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn cmd_compare(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let [a, b] = o.positional.as_slice() else { return Err(USAGE.into()) };
    let (da, db) = (open(a)?, open(b)?);
    let pa = da.extract_all(None, OcrPolicy::Never, o.dpi)?;
    let pb = db.extract_all(None, OcrPolicy::Never, o.dpi)?;
    let c = compare(&pa, &pb);
    println!("{}", serde_json::to_string_pretty(&c).map_err(|e| e.to_string())?);
    Ok(())
}

fn cmd_render(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let [input, page, out] = o.positional.as_slice() else { return Err(USAGE.into()) };
    let index = page
        .parse::<usize>()
        .map_err(|_| "page must be a number")?
        .saturating_sub(1);
    let raster = open(input)?.render(index, o.dpi).ok_or("no such page")?;
    std::fs::write(out, raster.to_png()?).map_err(|e| e.to_string())
}

/// OCR a scan and score the text against the original's text layer: the
/// character error rate (edit distance / reference length), with and without
/// spaces, per page. `--runs N` repeats the OCR to separate warm-up from the
/// steady state.
fn cmd_ocr_eval(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let [scan, original] = o.positional.as_slice() else { return Err(USAGE.into()) };
    let (scan, original) = (open(scan)?, open(original)?);
    let dir = o.models.as_ref().ok_or("pass --models DIR or set PDF2TYPST_MODELS")?;
    let ocr = load_ocr(dir, o.engine, o.batch)?;
    let reference = original.extract_all(None, OcrPolicy::Never, o.dpi)?;
    let mut total = [0_usize; 4];
    for run in 1..=o.runs.max(1) {
        let t = Instant::now();
        let pages: Vec<Page> = (0..scan.page_count())
            .map(|i| scan.extract(i, Some(&ocr), OcrPolicy::Always, o.dpi))
            .collect::<Result<_, _>>()?;
        eprintln!(
            "run {run}: {} pages in {:.2?} ({})",
            pages.len(),
            t.elapsed(),
            timing_line(&ocr)
        );
        if run < o.runs.max(1) {
            continue;
        }
        for (i, (hyp, re)) in pages.iter().zip(&reference).enumerate() {
            let (h, r) = (page_text(hyp), page_text(re));
            let squeeze =
                |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<Vec<char>>();
            let (d, n) = (
                edit_distance(
                    &h.chars().collect::<Vec<_>>(),
                    &r.chars().collect::<Vec<_>>(),
                ),
                r.chars().count(),
            );
            let (ds, ns) = (edit_distance(&squeeze(&h), &squeeze(&r)), squeeze(&r).len());
            println!(
                "page {}: {} lines (reference {}), CER {:.2}% ({d}/{n}), without spaces {:.2}% ({ds}/{ns})",
                i + 1,
                hyp.lines.len(),
                re.lines.len(),
                100.0 * d as f64 / n.max(1) as f64,
                100.0 * ds as f64 / ns.max(1) as f64
            );
            total = [total[0] + d, total[1] + n, total[2] + ds, total[3] + ns];
        }
    }
    println!(
        "total ({:?}): CER {:.2}%, without spaces {:.2}%",
        o.engine,
        100.0 * total[0] as f64 / total[1].max(1) as f64,
        100.0 * total[2] as f64 / total[3].max(1) as f64
    );
    Ok(())
}

/// The text of a page, lines in reading order (top to bottom, left to right),
/// spaces collapsed.
fn page_text(page: &Page) -> String {
    let mut lines: Vec<_> = page.lines.iter().collect();
    lines.sort_by(|a, b| {
        a.baseline()
            .total_cmp(&b.baseline())
            .then(a.left().total_cmp(&b.left()))
    });
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] =
                (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}
