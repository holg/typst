//! WebAssembly bindings for the pdf2typst browser demo: open a PDF, extract
//! its pages (with OCR where needed), emit Typst, compile it back to PDF with
//! Typst, and compare the two.
//!
//! Results that have structure cross the boundary as JSON strings.

use std::cell::RefCell;
use std::rc::Rc;

use pdf2typst::{Analysis, Document, Engine, Mode, Ocr, OcrPolicy, Page};
use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::PagedDocument;
use wasm_bindgen::prelude::*;

thread_local! {
    /// Typst's bundled fonts plus any the user added.
    static FONTS: RefCell<Vec<Font>> =
        RefCell::new(typst_assets::fonts().flat_map(|data| Font::iter(Bytes::new(data))).collect());
}

/// Runs once when the module is instantiated.
///
/// It runs the static constructors (the `inventory` registrations of cubecl's
/// IR, pliron) itself. Without this call the linker treats the module as a
/// "command" and wraps every export in a call to them, so each JS → wasm call,
/// wasm-bindgen's externref and malloc glue included, re-ran all of them: two
/// thirds of the WebGPU engine's time in the browser.
///
/// Rust panics (including wgpu validation errors, which cubecl turns into
/// panics) go to the console with their message.
#[wasm_bindgen(start)]
pub fn start() {
    #[cfg(target_family = "wasm")]
    // SAFETY: the linker-made constructor runner, called once, before any other export runs.
    unsafe {
        __wasm_call_ctors();
    }
    console_error_panic_hook::set_once();
}

#[cfg(target_family = "wasm")]
unsafe extern "C" {
    fn __wasm_call_ctors();
}

fn err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

/// One PDF being converted. The state an asynchronous page extraction
/// (WebGPU OCR) needs is shared (`Rc`), because a future cannot borrow `self`.
#[wasm_bindgen]
pub struct Converter {
    doc: Rc<Document>,
    name: String,
    ocr: Option<Rc<Ocr>>,
    pages: Rc<RefCell<Vec<Option<Page>>>>,
    analysis: Rc<RefCell<Option<Analysis>>>,
}

#[wasm_bindgen]
impl Converter {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: Vec<u8>, name: String) -> Result<Converter, JsError> {
        let doc = Document::open(bytes).map_err(err)?;
        let pages = vec![None; doc.page_count()];
        Ok(Self {
            doc: Rc::new(doc),
            name,
            ocr: None,
            pages: Rc::new(RefCell::new(pages)),
            analysis: Rc::new(RefCell::new(None)),
        })
    }

    #[wasm_bindgen(js_name = pageCount)]
    pub fn page_count(&self) -> usize {
        self.doc.page_count()
    }

    /// Whether the page has no visible text (a scan).
    #[wasm_bindgen(js_name = needsOcr)]
    pub fn needs_ocr(&self, page: usize) -> bool {
        self.doc.needs_ocr(page)
    }

    /// Loads the `PaddleOCR` detection and recognition models (ONNX) and the
    /// recognition model's character dictionary.
    /// `engine`: `tract` (the ONNX files), or with the `burn` feature `flex`
    /// (Burn on the CPU; models compiled in, `det`/`rec` unused). The GPU
    /// needs [`Converter::load_ocr_gpu`].
    #[wasm_bindgen(js_name = loadOcr)]
    pub fn load_ocr(
        &mut self,
        det: &[u8],
        rec: &[u8],
        dict: &str,
        engine: Option<String>,
    ) -> Result<(), JsError> {
        let engine: Engine = engine.as_deref().unwrap_or("tract").parse().map_err(err)?;
        self.ocr = Some(Rc::new(Ocr::with_engine(engine, det, rec, dict).map_err(err)?));
        Ok(())
    }

    /// Burn on WebGPU (feature `burn-gpu`). Resolves once the GPU is ready.
    #[wasm_bindgen(js_name = loadOcrGpu)]
    pub async fn load_ocr_gpu(dict: String) -> Result<OcrHandle, JsError> {
        #[cfg(feature = "burn-gpu")]
        return Ok(OcrHandle(Rc::new(Ocr::gpu_async(&dict).await.map_err(err)?)));
        #[cfg(not(feature = "burn-gpu"))]
        return Err(err(format!(
            "this build has no WebGPU OCR engine (feature `burn-gpu`); dictionary of {} bytes unused",
            dict.len()
        )));
    }

    /// Uses OCR loaded by [`Converter::load_ocr_gpu`].
    #[wasm_bindgen(js_name = useOcr)]
    pub fn use_ocr(&mut self, ocr: &OcrHandle) {
        self.ocr = Some(ocr.0.clone());
    }

    /// The OCR engine in use (`tract`, `flex`, `gpu`), if any.
    #[wasm_bindgen(js_name = ocrEngine)]
    pub fn ocr_engine(&self) -> Option<String> {
        self.ocr.as_ref().map(|o| {
            serde_json::to_value(o.engine())
                .unwrap_or_default()
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
    }

    /// Where the time of the last recognised page went (JSON, milliseconds).
    #[wasm_bindgen(js_name = ocrTiming)]
    pub fn ocr_timing(&self) -> String {
        serde_json::to_string(&self.ocr.as_ref().and_then(|o| o.timing()))
            .unwrap_or_default()
    }

    #[wasm_bindgen(js_name = hasOcr)]
    pub fn has_ocr(&self) -> bool {
        self.ocr.is_some()
    }

    /// Extracts one page. `policy` is `auto`, `always` or `never`.
    /// Returns `{"origin": "vector"|"ocr", "lines": n, "rules": n}`.
    #[wasm_bindgen(js_name = extractPage)]
    pub fn extract_page(
        &mut self,
        page: usize,
        policy: &str,
        dpi: f32,
    ) -> Result<String, JsError> {
        let policy: OcrPolicy = policy.parse().map_err(err)?;
        let p = self
            .doc
            .extract(page, self.ocr.as_deref(), policy, dpi)
            .map_err(err)?;
        Ok(self.store(page, p))
    }

    /// [`Converter::extract_page`] as a promise: required for WebGPU OCR,
    /// works with every engine.
    #[wasm_bindgen(js_name = extractPageAsync)]
    pub fn extract_page_async(
        &self,
        page: usize,
        policy: String,
        dpi: f32,
    ) -> js_sys::Promise {
        let (doc, ocr, pages, analysis) = (
            self.doc.clone(),
            self.ocr.clone(),
            self.pages.clone(),
            self.analysis.clone(),
        );
        wasm_bindgen_futures::future_to_promise(async move {
            let policy: OcrPolicy =
                policy.parse().map_err(|e: String| JsValue::from(err(e)))?;
            let p = doc
                .extract_async(page, ocr.as_deref(), policy, dpi)
                .await
                .map_err(|e| JsValue::from(err(e)))?;
            Ok(JsValue::from(store(&pages, &analysis, page, p)))
        })
    }

    fn store(&self, page: usize, p: Page) -> String {
        store(&self.pages, &self.analysis, page, p)
    }

    /// Analyses the extracted pages and returns the analysis as JSON.
    pub fn analyze(&mut self) -> Result<String, JsError> {
        let pages: Vec<Page> = self.pages.borrow().iter().flatten().cloned().collect();
        let analysis = pdf2typst::analyze(pages, &self.name);
        let json = serde_json::to_string(&analysis).map_err(err)?;
        *self.analysis.borrow_mut() = Some(analysis);
        Ok(json)
    }

    /// Typst source for the analysed document; `mode` is `flow` or `fixed`.
    pub fn emit(&self, mode: &str) -> Result<String, JsError> {
        let mode: Mode = mode.parse().map_err(err)?;
        let analysis = self.analysis.borrow();
        let analysis = analysis.as_ref().ok_or_else(|| err("call analyze() first"))?;
        Ok(pdf2typst::emit(analysis, mode))
    }

    /// Renders a page of the original as PNG.
    #[wasm_bindgen(js_name = renderPage)]
    pub fn render_page(&self, page: usize, dpi: f32) -> Result<Vec<u8>, JsError> {
        self.doc
            .render(page, dpi)
            .ok_or_else(|| err("no such page"))?
            .to_png()
            .map_err(err)
    }

    /// Compares the extracted original with a generated PDF (JSON). Scanned
    /// pages are compared through their OCR result.
    #[wasm_bindgen(js_name = compareWith)]
    pub fn compare_with(&self, pdf: Vec<u8>) -> Result<String, JsError> {
        let generated = Document::open(pdf).map_err(err)?;
        let generated =
            generated.extract_all(None, OcrPolicy::Never, 72.0).map_err(err)?;
        // Scanned pages: decide weights, snap sizes and colours as the analysis does.
        let mut original: Vec<Page> =
            self.pages.borrow().iter().flatten().cloned().collect();
        pdf2typst::analyze::normalize_ocr(&mut original);
        serde_json::to_string(&pdf2typst::compare(&original, &generated)).map_err(err)
    }
}

/// Stores an extracted page and returns its summary (JSON).
fn store(
    pages: &RefCell<Vec<Option<Page>>>,
    analysis: &RefCell<Option<Analysis>>,
    index: usize,
    p: Page,
) -> String {
    let summary = serde_json::json!({ "origin": p.origin, "lines": p.lines.len(), "rules": p.rules.len() });
    pages.borrow_mut()[index] = Some(p);
    *analysis.borrow_mut() = None;
    summary.to_string()
}

/// OCR models loaded asynchronously (WebGPU), to hand to a [`Converter`].
#[wasm_bindgen]
pub struct OcrHandle(Rc<Ocr>);

/// The result of compiling Typst source.
#[wasm_bindgen]
pub struct Compiled {
    pdf: Vec<u8>,
    warnings: String,
    pages: usize,
}

#[wasm_bindgen]
impl Compiled {
    #[wasm_bindgen(getter)]
    pub fn pdf(&self) -> Vec<u8> {
        self.pdf.clone()
    }

    /// Warnings, one per line (`line N: message`).
    #[wasm_bindgen(getter)]
    pub fn warnings(&self) -> String {
        self.warnings.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn pages(&self) -> usize {
        self.pages
    }
}

/// Compiles Typst source to PDF.
#[wasm_bindgen]
pub fn compile(source: &str) -> Result<Compiled, JsError> {
    let world = DemoWorld::new(source);
    let result = typst::compile::<PagedDocument>(&world);
    let warnings = diagnostics(&world, &result.warnings);
    let document = result.output.map_err(|e| err(diagnostics(&world, &e)))?;
    let exported = typst_pdf::pdf(&document, &typst_pdf::PdfOptions::default());
    let pdf = exported.output.map_err(|e| err(diagnostics(&world, &e)))?;
    let warnings = [warnings, diagnostics(&world, &exported.warnings)]
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let pages = document.pages().len();
    comemo::evict(10);
    Ok(Compiled { pdf, warnings, pages })
}

/// Adds a font file (TTF, OTF, TTC) for compilation. Returns its family
/// names as a JSON array.
#[wasm_bindgen(js_name = addFont)]
pub fn add_font(bytes: Vec<u8>) -> Result<String, JsError> {
    let fonts: Vec<Font> = Font::iter(Bytes::new(bytes)).collect();
    if fonts.is_empty() {
        return Err(err("not a font file Typst can read (TTF, OTF or TTC)"));
    }
    let mut families: Vec<String> =
        fonts.iter().map(|f| f.info().family.clone()).collect();
    families.dedup();
    FONTS.with(|all| all.borrow_mut().extend(fonts));
    serde_json::to_string(&families).map_err(err)
}

/// Families of all fonts available to the compiler (JSON array).
#[wasm_bindgen(js_name = fontFamilies)]
pub fn font_families() -> String {
    let mut families: Vec<String> =
        FONTS.with(|f| f.borrow().iter().map(|f| f.info().family.clone()).collect());
    families.sort();
    families.dedup();
    serde_json::to_string(&families).unwrap_or_default()
}

/// Renders a page of any PDF (the compiled output) as PNG.
#[wasm_bindgen(js_name = renderPdf)]
pub fn render_pdf(pdf: Vec<u8>, page: usize, dpi: f32) -> Result<Vec<u8>, JsError> {
    let pdf = pdf2typst::raster::open(pdf).map_err(err)?;
    pdf2typst::raster::render(&pdf, page, dpi)
        .ok_or_else(|| err("no such page"))?
        .to_png()
        .map_err(err)
}

#[wasm_bindgen(js_name = pdfPageCount)]
pub fn pdf_page_count(pdf: Vec<u8>) -> Result<usize, JsError> {
    Ok(pdf2typst::raster::page_count(&pdf2typst::raster::open(pdf).map_err(err)?))
}

fn diagnostics(world: &DemoWorld, diags: &[SourceDiagnostic]) -> String {
    diags
        .iter()
        .map(|d| {
            let line = d
                .span
                .id()
                .filter(|&id| id == world.main.id())
                .and_then(|_| world.range(d.span))
                .and_then(|r| world.main.lines().byte_to_line(r.start));
            let mut msg = match line {
                Some(l) => format!("line {}: {}", l + 1, d.message),
                None => d.message.to_string(),
            };
            for hint in &d.hints {
                msg.push_str(&format!(" (hint: {})", hint.v));
            }
            msg
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A world with one source file and the registered fonts.
struct DemoWorld {
    main: Source,
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

impl DemoWorld {
    fn new(source: &str) -> Self {
        let path = VirtualPath::new("main.typ").expect("a valid path");
        let id = RootedPath::new(VirtualRoot::Project, path).intern();
        let fonts = FONTS.with(|f| f.borrow().clone());
        Self {
            main: Source::new(id, source.to_string()),
            library: LazyHash::new(Library::new([typst_pdf::FORMAT])),
            book: LazyHash::new(FontBook::from_fonts(fonts.iter())),
            fonts,
        }
    }
}

impl World for DemoWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            Ok(self.main.clone())
        } else {
            Err(FileError::NotFound(id.vpath().get_without_slash().into()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        Err(FileError::NotFound(id.vpath().get_without_slash().into()))
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        #[cfg(target_arch = "wasm32")]
        {
            let now = js_sys::Date::new_0();
            Datetime::from_ymd(
                now.get_full_year() as i32,
                now.get_month() as u8 + 1,
                now.get_date() as u8,
            )
        }
        #[cfg(not(target_arch = "wasm32"))]
        None
    }
}
