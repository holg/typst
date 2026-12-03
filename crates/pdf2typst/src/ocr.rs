//! `PaddleOCR` (PP-OCR detection + recognition models) on one of several
//! engines: tract (the ONNX files, through `pdf_oxide`), or Burn (the same
//! models converted to Rust code at build time, feature `burn`) on the CPU or
//! (feature `burn-gpu`) the GPU. Pre- and post-processing are the same for
//! all engines, so only the inference differs.

use std::cell::Cell;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, Rgb, RgbImage};
use pdf_oxide::ocr::{OcrConfig, TextDetector, TextRecognizer, crop_text_region};
use serde::Serialize;
use web_time::Instant;

use crate::measure::{detect_rules, measure_line};
use crate::model::{Line, Rule};
use crate::raster::Raster;

/// Input height of the recognition model.
const REC_HEIGHT: u32 = 48;
/// Lines below this recognition confidence are dropped.
const MIN_CONFIDENCE: f32 = 0.3;

/// What runs the models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// tract on the CPU (the ONNX files, through `pdf_oxide`).
    Tract,
    /// Burn's Flex backend on the CPU.
    Flex,
    /// Burn on the GPU: wgpu natively, WebGPU in the browser.
    Gpu,
}

impl std::str::FromStr for Engine {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "tract" => Ok(Self::Tract),
            "flex" => Ok(Self::Flex),
            "gpu" | "webgpu" | "wgpu" => Ok(Self::Gpu),
            _ => Err(format!(
                "unknown OCR engine `{s}` (expected `tract`, `flex` or `gpu`)"
            )),
        }
    }
}

/// Where the time of the last recognised page went, in milliseconds.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Timing {
    pub engine: Option<Engine>,
    /// Rendering the page (set by [`crate::Document::extract`]).
    pub render: f64,
    /// Detection: pre-processing, model and box extraction.
    pub det: f64,
    /// Of `det`, the model alone (Burn engines only).
    pub det_model: Option<f64>,
    /// Cutting out and scaling the line images.
    pub crop: f64,
    /// Recognition of all lines: pre-processing, model and decoding.
    pub rec: f64,
    /// Of `rec`, the model alone (Burn engines only).
    pub rec_model: Option<f64>,
    /// Measuring sizes, weights and colours of the lines.
    pub measure: f64,
    pub boxes: usize,
    /// Recognition model calls (lines of one width bucket are batched).
    pub rec_calls: usize,
    pub lines: usize,
    /// Detection input size (width × height).
    pub det_input: [usize; 2],
}

enum Inner {
    Tract {
        detector: Box<TextDetector>,
        recognizer: Box<TextRecognizer>,
    },
    #[cfg(feature = "burn")]
    /// Both variants are boxed: the Burn models are large and stored inline.
    Burn(Box<crate::ocr_burn::BurnModels>),
}

/// A loaded `PaddleOCR` model pair.
pub struct Ocr {
    inner: Inner,
    engine: Engine,
    config: OcrConfig,
    /// The recognition classes: CTC blank, the dictionary, space.
    #[cfg_attr(not(feature = "burn"), allow(dead_code))]
    dict: Vec<char>,
    timing: Cell<Option<Timing>>,
    /// Most lines recognised in one model call (Burn engines; tract reads one at a time).
    rec_batch: usize,
}

/// Default for [`Ocr::set_rec_batch`]: batching the lines of a width bucket
/// saves ~10% on the GPU and costs ~10–25% on Flex (measured natively).
fn default_rec_batch(engine: Engine) -> usize {
    if engine == Engine::Gpu { 16 } else { 1 }
}

fn config() -> OcrConfig {
    OcrConfig::builder()
        // A4 at 300 dpi is ~2480×3500 px; detecting at 1600 px keeps
        // 8 pt text around 13 px high, which DBNet still finds reliably.
        .det_max_side(1600)
        .det_threshold(0.3)
        .box_threshold(0.5)
        .rec_threshold(MIN_CONFIDENCE)
        .rec_target_height(REC_HEIGHT)
        .num_threads(1)
        .detect_styles(false)
        .build()
}

/// The recognition classes as `pdf_oxide` reads them: blank at 0, then the
/// first character of every non-empty line, then a space unless the
/// dictionary ends with one.
fn classes(dict: &str) -> Result<Vec<char>, String> {
    let mut classes = vec!['\0'];
    classes.extend(
        dict.lines()
            .filter(|l| !l.is_empty())
            .filter_map(|l| l.chars().next()),
    );
    if classes.len() == 1 {
        return Err("the OCR dictionary is empty".into());
    }
    if classes.last() != Some(&' ') {
        classes.push(' ');
    }
    Ok(classes)
}

impl Ocr {
    /// Loads the detection model, the recognition model and its character
    /// dictionary (one character per line, as in `PaddleOCR`'s `inference.yml`)
    /// for tract.
    pub fn new(det: &[u8], rec: &[u8], dict: &str) -> Result<Self, String> {
        Self::with_engine(Engine::Tract, det, rec, dict)
    }

    /// Like [`Ocr::new`] on the given engine. The Burn engines carry their
    /// models compiled in (converted from the same ONNX files at build time)
    /// and use only the dictionary. In the browser, the GPU needs
    /// [`Ocr::gpu_async`].
    pub fn with_engine(
        engine: Engine,
        det: &[u8],
        rec: &[u8],
        dict: &str,
    ) -> Result<Self, String> {
        let config = config();
        let inner = match engine {
            Engine::Tract => {
                let load =
                    |e: pdf_oxide::ocr::OcrError| format!("cannot load OCR models: {e}");
                Inner::Tract {
                    detector: Box::new(
                        TextDetector::from_bytes(det, config.clone()).map_err(load)?,
                    ),
                    recognizer: Box::new(
                        TextRecognizer::from_bytes(rec, dict, config.clone())
                            .map_err(load)?,
                    ),
                }
            }
            #[cfg(feature = "burn")]
            Engine::Flex => Inner::Burn(Box::new(crate::ocr_burn::BurnModels::flex())),
            #[cfg(all(feature = "burn-gpu", not(target_arch = "wasm32")))]
            Engine::Gpu => Inner::Burn(Box::new(crate::ocr_burn::BurnModels::gpu())),
            #[cfg(all(feature = "burn-gpu", target_arch = "wasm32"))]
            Engine::Gpu => {
                return Err(
                    "WebGPU must be initialised asynchronously (Ocr::gpu_async)".into()
                );
            }
            #[allow(unreachable_patterns)]
            _ => {
                return Err(format!(
                    "the {engine:?} OCR engine is not compiled in (features `burn`, `burn-gpu`)"
                ));
            }
        };
        Ok(Self {
            inner,
            engine,
            config,
            dict: classes(dict)?,
            timing: Cell::new(None),
            rec_batch: default_rec_batch(engine),
        })
    }

    /// Burn on the GPU, initialised asynchronously (required in the browser).
    #[cfg(feature = "burn-gpu")]
    pub async fn gpu_async(dict: &str) -> Result<Self, String> {
        let models = crate::ocr_burn::BurnModels::gpu_async().await?;
        Ok(Self {
            inner: Inner::Burn(Box::new(models)),
            engine: Engine::Gpu,
            config: config(),
            dict: classes(dict)?,
            timing: Cell::new(None),
            rec_batch: default_rec_batch(Engine::Gpu),
        })
    }

    pub fn engine(&self) -> Engine {
        self.engine
    }

    /// Most lines of one width recognised in one model call (Burn engines;
    /// 1 = one call per line, as tract does).
    pub fn set_rec_batch(&mut self, lines: usize) {
        self.rec_batch = lines.max(1);
    }

    /// Where the time of the last recognised page went.
    pub fn timing(&self) -> Option<Timing> {
        let t = self.timing.take();
        self.timing.set(t.clone());
        t
    }

    pub(crate) fn set_render_time(&self, ms: f64) {
        if let Some(mut t) = self.timing.take() {
            t.render = ms;
            self.timing.set(Some(t));
        }
    }

    /// Recognises a page image and measures the style of every line.
    pub fn page(&self, raster: &Raster) -> Result<(Vec<Line>, Vec<Rule>), String> {
        pollster::block_on(self.page_async(raster))
    }

    /// [`Ocr::page`] for engines that read their results back asynchronously
    /// (WebGPU in the browser).
    pub async fn page_async(
        &self,
        raster: &Raster,
    ) -> Result<(Vec<Line>, Vec<Rule>), String> {
        let mut t = Timing { engine: Some(self.engine), ..Timing::default() };
        let image = DynamicImage::ImageRgb8(raster.to_image());

        let clock = Instant::now();
        let boxes = self.detect(&image, &mut t).await?;
        t.det = ms(clock);
        t.boxes = boxes.len();

        let clock = Instant::now();
        let crops = boxes
            .iter()
            .map(|b| {
                crop_text_region(&image, &b.polygon)
                    .map(|c| bucketed(&c))
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        t.crop = ms(clock);
        let clock = Instant::now();
        let texts = self.recognize(&crops, &mut t).await?;
        t.rec = ms(clock);

        let clock = Instant::now();
        let mut lines = Vec::new();
        for (b, (text, confidence)) in boxes.iter().zip(texts) {
            if confidence < MIN_CONFIDENCE || text.trim().is_empty() {
                continue;
            }
            let xs = b.polygon.map(|p| p[0]);
            let ys = b.polygon.map(|p| p[1]);
            let rect = [
                xs.iter().copied().fold(f32::MAX, f32::min),
                ys.iter().copied().fold(f32::MAX, f32::min),
                xs.iter().copied().fold(0.0, f32::max),
                ys.iter().copied().fold(0.0, f32::max),
            ];
            if let Some(spans) = measure_line(raster, rect, &text, confidence) {
                lines.push(Line { spans });
            }
        }
        t.measure += ms(clock);
        lines.sort_by(|a, b| {
            a.baseline()
                .total_cmp(&b.baseline())
                .then(a.left().total_cmp(&b.left()))
        });
        let clock = Instant::now();
        let rules = detect_rules(raster);
        t.measure += ms(clock);
        t.lines = lines.len();
        self.timing.set(Some(t));
        Ok((lines, rules))
    }

    async fn detect(
        &self,
        image: &DynamicImage,
        t: &mut Timing,
    ) -> Result<Vec<pdf_oxide::ocr::DetectedBox>, String> {
        match &self.inner {
            Inner::Tract { detector, .. } => {
                let (w, h) = image.dimensions();
                let scale = (self.config.det_max_side as f32 / w.max(h) as f32).min(1.0);
                t.det_input = [(w as f32 * scale) as usize, (h as f32 * scale) as usize]
                    .map(|v| v.div_ceil(32) * 32);
                detector
                    .detect(image)
                    .map_err(|e| format!("text detection failed: {e}"))
            }
            #[cfg(feature = "burn")]
            Inner::Burn(models) => {
                let c = &self.config;
                let (input, scale) = pdf_oxide::ocr::preprocess_for_detection(
                    image,
                    &c.det_resize_strategy,
                )
                .map_err(|e| format!("text detection failed: {e}"))?;
                t.det_input = [input.shape()[3], input.shape()[2]];
                let clock = Instant::now();
                let prob = models.detect(&input).await?;
                t.det_model = Some(ms(clock));
                crate::dbnet::extract_boxes(
                    prob.view(),
                    c.det_threshold,
                    c.box_threshold,
                    c.max_candidates,
                    c.unclip_ratio,
                    scale,
                )
            }
        }
    }

    /// Text and confidence of every line crop.
    #[cfg_attr(not(feature = "burn"), allow(unused_variables))]
    async fn recognize(
        &self,
        crops: &[DynamicImage],
        t: &mut Timing,
    ) -> Result<Vec<(String, f32)>, String> {
        match &self.inner {
            Inner::Tract { recognizer, .. } => crops
                .iter()
                .map(|crop| {
                    t.rec_calls += 1;
                    let r = recognizer
                        .recognize(crop)
                        .map_err(|e| format!("text recognition failed: {e}"))?;
                    Ok((r.text, r.confidence))
                })
                .collect(),
            #[cfg(feature = "burn")]
            Inner::Burn(models) => {
                // Crops of one width bucket go through the model together.
                let mut order: Vec<usize> = (0..crops.len()).collect();
                order.sort_by_key(|&i| crops[i].width());
                let mut out = vec![(String::new(), 0.0); crops.len()];
                let mut model_ms = 0.0;
                for group in order.chunk_by(|&a, &b| crops[a].width() == crops[b].width())
                {
                    for batch in group.chunks(self.rec_batch) {
                        let inputs = batch
                            .iter()
                            .map(|&i| {
                                pdf_oxide::ocr::preprocess_for_recognition(
                                    &crops[i], REC_HEIGHT,
                                )
                            })
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| format!("text recognition failed: {e}"))?;
                        let views: Vec<_> = inputs.iter().map(|a| a.view()).collect();
                        let input = ndarray::concatenate(ndarray::Axis(0), &views)
                            .map_err(|e| e.to_string())?;
                        let clock = Instant::now();
                        let (steps, classes, probs) = models.recognize(&input).await?;
                        model_ms += ms(clock);
                        t.rec_calls += 1;
                        for (&i, line) in
                            batch.iter().zip(probs.chunks_exact(steps * classes))
                        {
                            out[i] = ctc_greedy(line, steps, classes, &self.dict);
                        }
                    }
                }
                t.rec_model = Some(model_ms);
                Ok(out)
            }
        }
    }
}

/// CTC greedy decoding as `pdf_oxide` does it: arg-max per step, repeats and
/// blanks dropped, confidence = geometric mean of the kept characters.
#[cfg_attr(not(feature = "burn"), allow(dead_code))]
fn ctc_greedy(
    probs: &[f32],
    steps: usize,
    classes: usize,
    dict: &[char],
) -> (String, f32) {
    let mut text = String::new();
    let (mut log_sum, mut kept) = (0.0_f32, 0_usize);
    let mut prev = 0;
    for step in probs.chunks_exact(classes).take(steps) {
        let (best, p) = step
            .iter()
            .copied()
            .enumerate()
            .fold((0, f32::MIN), |m, (i, p)| if p > m.1 { (i, p) } else { m });
        if best != prev && best != 0 && best < dict.len() && dict[best] != '\0' {
            text.push(dict[best]);
            log_sum += libm::logf(p);
            kept += 1;
        }
        prev = best;
    }
    let confidence = if kept == 0 { 0.0 } else { libm::expf(log_sum / kept as f32) };
    (text, confidence)
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

/// Scales a line crop to the model's input height and pads it with white to
/// one of a few widths. tract compiles an optimised plan per input shape (and
/// Burn's GPU engine compiles kernels per shape); without buckets almost every
/// line would get its own (slow) compilation.
fn bucketed(crop: &DynamicImage) -> DynamicImage {
    const WIDTHS: &[u32] = &[
        128, 256, 384, 512, 768, 1024, 1280, 1536, 1792, 2048, 2304, 2560, 3072, 3584,
        4096,
    ];
    let (w, h) = crop.dimensions();
    let width =
        ((w as f32 * REC_HEIGHT as f32 / h.max(1) as f32).round() as u32).clamp(4, 4096);
    let scaled = crop.resize_exact(width, REC_HEIGHT, FilterType::Triangle).to_rgb8();
    let bucket = WIDTHS.iter().copied().find(|&b| b >= width).unwrap_or(4096);
    let mut padded = RgbImage::from_pixel(bucket, REC_HEIGHT, Rgb([255, 255, 255]));
    image::imageops::replace(&mut padded, &scaled, 0, 0);
    DynamicImage::ImageRgb8(padded)
}
