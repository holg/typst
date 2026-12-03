// Runs the WebAssembly module off the main thread: OCR takes seconds per page.

import init, { Converter, compile, addFont, fontFamilies, renderPdf } from './pkg/pdf2typst_wasm.js';

// The WebGPU OCR engine, set up once per worker (the GPU device lives as long as it).
let gpuOcr = null;

const PREVIEW_DPI = 110;
const ready = init();

let conv = null;
let models = null;

const post = (type, data = {}, transfer = []) => self.postMessage({ type, ...data }, transfer);
const progress = (text, value = null) => post('progress', { text, value });
// Let queued progress messages reach the page before a long synchronous call.
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
const png = (bytes) => new Blob([bytes], { type: 'image/png' });

// `onnx`: also the ONNX files (tract); the Burn engines need only the dictionary.
async function loadModels(onnx = true) {
  if (!models && !onnx) {
    const r = await fetch('./models/dict.txt');
    if (!r.ok) throw new Error(`./models/dict.txt: ${r.status} ${r.statusText}`);
    return { dict: await r.text() };
  }
  if (!models) {
    progress('Downloading OCR models (6 MB)…');
    const get = (url) => fetch(url).then((r) => {
      if (!r.ok) throw new Error(`${url}: ${r.status} ${r.statusText}`);
      return r;
    });
    const [det, rec, dict] = await Promise.all([
      get('./models/det.onnx').then((r) => r.arrayBuffer()),
      get('./models/rec.onnx').then((r) => r.arrayBuffer()),
      get('./models/dict.txt').then((r) => r.text()),
    ]);
    models = { det: new Uint8Array(det), rec: new Uint8Array(rec), dict };
  }
  return models;
}

async function convert({ pdf, name, mode, ocr, engine = 'tract', dpi }) {
  await ready;
  progress('Reading PDF…');
  await tick();
  conv?.free();
  conv = new Converter(new Uint8Array(pdf), name);
  const n = conv.pageCount();
  const pageNeedsOcr = (i) => ocr === 'always' || (ocr === 'auto' && conv.needsOcr(i));
  const anyOcr = [...Array(n).keys()].some(pageNeedsOcr);
  let ocrLoadMs = null;
  if (anyOcr && !conv.hasOcr()) {
    const t0 = performance.now();
    if (engine === 'gpu') {
      progress('Setting up WebGPU for OCR…');
      await tick();
      const dict = (await loadModels(false)).dict;
      gpuOcr ??= await Converter.loadOcrGpu(dict);
      conv.useOcr(gpuOcr);
    } else {
      // Burn (flex) has the models compiled in and needs only the dictionary.
      const m = await loadModels(engine === 'tract');
      progress('Loading OCR models…');
      await tick();
      const none = new Uint8Array();
      conv.loadOcr(m.det ?? none, m.rec ?? none, m.dict, engine);
    }
    ocrLoadMs = Math.round(performance.now() - t0);
    console.log('[pdf2typst-bench] ocr-load', JSON.stringify({ engine, ms: ocrLoadMs }));
  }

  const pages = [];
  for (let i = 0; i < n; i++) {
    const usesOcr = pageNeedsOcr(i);
    progress(`Page ${i + 1} of ${n}: ${usesOcr ? 'recognising text with PaddleOCR…' : 'reading text and fonts…'}`, i / n);
    await tick();
    const t0 = performance.now();
    const summary = JSON.parse(await conv.extractPageAsync(i, ocr, dpi));
    summary.ms = Math.round(performance.now() - t0);
    if (summary.origin === 'ocr') summary.timing = JSON.parse(conv.ocrTiming());
    console.log('[pdf2typst-bench] page', JSON.stringify({ name, page: i + 1, ...summary }));
    pages.push(summary);
  }

  progress('Analysing styles and layout…', 1);
  await tick();
  const analysis = JSON.parse(conv.analyze());
  post('analysis', { analysis, pages, engine: anyOcr ? engine : null, ocrLoadMs });

  progress('Rendering the original…');
  await tick();
  const images = [];
  for (let i = 0; i < n; i++) images.push(png(conv.renderPage(i, PREVIEW_DPI)));
  post('originals', { images });

  await emit(mode);
}

async function emit(mode) {
  const typ = conv.emit(mode);
  post('typ', { typ, mode });
  await compileAndCompare(typ);
}

async function compileAndCompare(typ) {
  progress('Typesetting with Typst…');
  await tick();
  let compiled;
  try {
    compiled = compile(typ);
  } catch (e) {
    post('compile-error', { message: String(e?.message ?? e) });
    return;
  }
  const pdf = compiled.pdf;
  const warnings = compiled.warnings;
  const pageCount = compiled.pages;
  compiled.free();

  progress('Comparing with the original…');
  await tick();
  const comparison = JSON.parse(conv.compareWith(pdf));
  const images = [];
  for (let i = 0; i < pageCount; i++) images.push(png(renderPdf(pdf, i, PREVIEW_DPI)));
  post('compiled', { pdf, warnings, comparison, images }, [pdf.buffer]);
}

async function addFonts({ files, typ }) {
  await ready;
  const added = [];
  const failed = [];
  for (const { name, data } of files) {
    try {
      added.push(...JSON.parse(addFont(new Uint8Array(data))));
    } catch (e) {
      failed.push(`${name}: ${e?.message ?? e}`);
    }
  }
  post('fonts', { added: [...new Set(added)], failed, all: JSON.parse(fontFamilies()) });
  if (typ && conv) await compileAndCompare(typ);
}

self.onmessage = async ({ data }) => {
  try {
    if (data.type === 'convert') await convert(data);
    else if (data.type === 'mode') await emit(data.mode);
    else if (data.type === 'compile') await compileAndCompare(data.typ);
    else if (data.type === 'fonts') await addFonts(data);
    post('done');
    console.log('[pdf2typst-bench] done', data.type);
  } catch (e) {
    post('error', { message: String(e?.message ?? e) });
    console.log('[pdf2typst-bench] done with error:', String(e?.message ?? e));
  }
};
