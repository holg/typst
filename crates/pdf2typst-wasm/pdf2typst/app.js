// Page logic: hands files to the worker and shows what comes back.

const $ = (id) => document.getElementById(id);
const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });

const state = {
  name: '',
  // Browsers restore form fields on reload: start from what is checked.
  mode: document.querySelector('input[name=mode]:checked')?.value ?? 'flow',
  busy: false,
  analysis: null,
  pages: [],
  typ: '',
  originals: [],
  generated: [],
  missingFonts: [],
  urls: [],
  // The PDF shown, kept to run it again with another engine.
  file: null,
  // One entry per conversion, for the engine comparison.
  runs: [],
  // The conversion in progress, which the Typst source still has to reach.
  run: null,
};

// ---------------------------------------------------------------- input

$('file').addEventListener('change', (e) => e.target.files[0] && openFile(e.target.files[0]));
const drop = $('drop');
drop.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.add('over'); });
drop.addEventListener('dragleave', () => drop.classList.remove('over'));
drop.addEventListener('drop', (e) => {
  e.preventDefault();
  drop.classList.remove('over');
  const file = [...e.dataTransfer.files].find((f) => f.type === 'application/pdf' || f.name.toLowerCase().endsWith('.pdf'));
  if (file) openFile(file);
});

for (const radio of document.querySelectorAll('input[name=mode]')) {
  radio.addEventListener('change', () => {
    state.mode = radio.value;
    if (state.analysis && !state.busy) run({ type: 'mode', mode: state.mode });
  });
}

// Another engine runs the document again; its numbers join the comparison.
$('engine').addEventListener('change', () => {
  if (state.file && !state.busy) openFile(state.file);
});
$('run-again').addEventListener('click', () => {
  if (state.file && !state.busy) openFile(state.file);
});
$('clear-runs').addEventListener('click', () => {
  state.runs = [];
  showRuns();
});

async function openFile(file) {
  state.file = file;
  state.name = file.name;
  $('file-name').textContent = `${file.name} · ${(file.size / 1024).toFixed(0)} KB`;
  const pdf = await file.arrayBuffer();
  run({ type: 'convert', pdf, name: file.name, mode: state.mode, ocr: $('ocr').value, engine: $('engine').value, dpi: 300 }, [pdf]);
}

// A sample can be given in the URL: index.html?pdf=samples/letter.pdf,
// with &ocr=auto|always|never, &engine=tract|flex|gpu and &runs=N.
const params = new URLSearchParams(location.search);
for (const key of ['ocr', 'engine']) {
  if (params.get(key)) $(key).value = params.get(key);
}
if (!navigator.gpu) $('engine').querySelector('option[value=gpu]').disabled = true;
const sample = params.get('pdf');
// &runs=N converts the sample N times in a row: the first run is cold, the rest warm.
let runsLeft = Math.max(1, Number(params.get('runs')) || 1) - 1;
if (sample) {
  fetch(sample)
    .then((r) => (r.ok ? r.blob() : Promise.reject(new Error(`${sample}: ${r.status}`))))
    .then((blob) => openFile(new File([blob], sample.split('/').pop(), { type: 'application/pdf' })))
    .catch((e) => showError(e.message));
}

// ---------------------------------------------------------------- worker

function run(message, transfer = []) {
  state.busy = true;
  setBusy(true);
  $('error').hidden = true;
  worker.postMessage(message, transfer);
}

worker.onmessage = ({ data }) => {
  switch (data.type) {
    case 'progress':
      $('status').hidden = false;
      $('status-text').textContent = data.text;
      if (data.value === null) $('progress').removeAttribute('value');
      else $('progress').value = data.value;
      break;
    case 'analysis':
      state.analysis = data.analysis;
      state.pages = data.pages;
      state.generated = [];
      state.run = { name: state.name, mode: state.mode, engine: data.engine, loadMs: data.ocrLoadMs, pages: data.pages, typ: null };
      state.runs.push(state.run);
      showAnalysis();
      showRuns();
      break;
    case 'originals':
      state.originals = data.images.map(url);
      showPages();
      break;
    case 'typ':
      if (state.run) {
        state.run.typ = data.typ;
        state.run = null;
        showRuns();
      }
      state.typ = data.typ;
      $('typ').value = data.typ;
      $('dl-typ').href = url(new Blob([data.typ], { type: 'text/plain' }));
      $('dl-typ').download = baseName() + '.typ';
      break;
    case 'compiled':
      $('compile-msg').textContent = `Compiled: ${data.images.length} page${data.images.length === 1 ? '' : 's'}.`;
      $('compile-msg').className = 'ok';
      $('dl-pdf').href = url(new Blob([data.pdf], { type: 'application/pdf' }));
      $('dl-pdf').download = baseName() + '.typst.pdf';
      state.generated = data.images.map(url);
      showTypstMessages(data.warnings, false);
      showFidelity(data.comparison);
      showPages();
      break;
    case 'compile-error':
      $('compile-msg').textContent = 'Typst reported errors.';
      $('compile-msg').className = 'bad';
      showTypstMessages(data.message, true);
      selectTab('source');
      break;
    case 'fonts':
      if (data.failed.length) showError(data.failed.join('\n'));
      $('font-status').dataset.added = data.added.join(', ');
      break;
    case 'error':
      showError(data.message);
      // fall through
    case 'done':
      state.busy = false;
      setBusy(false);
      state.run = null;
      if (state.file && runsLeft > 0) {
        runsLeft -= 1;
        openFile(state.file);
      }
      $('status').hidden = true;
      break;
  }
};
worker.onerror = (e) => {
  showError(e.message || 'The worker failed to start. Did you run build.sh?');
  state.busy = false;
  setBusy(false);
};

function setBusy(busy) {
  for (const el of document.querySelectorAll('#recompile, #local-fonts, input[name=mode], #ocr, #engine, #file, #font-files, #run-again')) {
    el.disabled = busy;
  }
}

function showError(message) {
  $('error').hidden = false;
  $('error').textContent = message;
}

function url(blob) {
  const u = URL.createObjectURL(blob);
  state.urls.push(u);
  return u;
}

function baseName() {
  return state.name.replace(/\.pdf$/i, '') || 'document';
}

// ---------------------------------------------------------------- results

const fmt = (v, digits = 1) => Number(v).toFixed(digits).replace(/\.0+$/, '').replace(/(\.\d*?)0+$/, '$1');
const mm = (pt) => `${fmt((pt * 25.4) / 72)} mm`;
const hex = ([r, g, b]) => '#' + [r, g, b].map((c) => c.toString(16).padStart(2, '0')).join('');
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

function dl(el, rows) {
  el.innerHTML = rows.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${v}</dd>`).join('');
}

function showAnalysis() {
  const a = state.analysis;
  $('results').hidden = false;
  const body = a.styles[a.body].style;
  const ocrPages = state.pages.filter((p) => p.origin === 'ocr');
  const ocrTiming = (t) => t ? ` (${t.engine}: render ${t.render.toFixed(0)} · detect ${t.det.toFixed(0)} · crop ${t.crop.toFixed(0)} · recognise ${t.rec.toFixed(0)} in ${t.rec_calls} calls · measure ${t.measure.toFixed(0)} ms)` : '';
  const timing = state.pages.map((p, i) => `${i + 1}: ${p.origin === 'ocr' ? 'OCR' : 'text'} · ${p.lines} lines · ${p.ms} ms${ocrTiming(p.timing)}`).join('<br>');
  const m = a.margin;
  dl($('doc-info'), [
    ['Pages', `${state.pages.length}${ocrPages.length ? ` (${ocrPages.length} recognised with OCR)` : ''}<div class="hint">${timing}</div>`],
    ['Paper', `${a.paper ? esc(a.paper) + (a.flipped ? ', landscape' : '') : 'custom'} · ${fmt(a.width)} × ${fmt(a.height)} pt`],
    ['Margins', `left ${mm(m.left)} · right ${mm(m.right)} · top ${mm(m.top)} · bottom ${mm(m.bottom)}`],
    ['Body text', `${esc(body.font ?? 'unknown font')} · ${fmt(body.size, 2)} pt · line spacing ${fmt(a.leading, 2)} pt · paragraph spacing ${fmt(a.spacing, 2)} pt`],
    ['Paragraphs', `${a.justify ? 'justified' : 'left-aligned'}${a.lang ? ` · language ${esc(a.lang)}` : ''}`],
  ]);

  const rows = a.styles.map((s) => {
    const st = s.style;
    const role = s.role === 'Body' ? 'body text' : s.role === 'Inline' ? 'inline' : `heading ${s.role.Heading}`;
    return `<tr>
      <td><code>${esc(s.name)}</code></td><td>${role}</td>
      <td>${esc(st.font ?? '—')}</td><td>${fmt(st.size, 2)} pt</td>
      <td>${st.weight}${st.italic ? ' italic' : ''}</td>
      <td><span class="swatch" style="background:${hex(st.color)}"></span><code>${hex(st.color)}</code></td>
      <td class="num">${s.chars}</td><td class="sample">${esc(s.sample)}</td></tr>`;
  });
  $('styles').querySelector('tbody').innerHTML = rows.join('');
  $('notes').innerHTML = a.warnings.map((w) => `<li>${esc(w)}</li>`).join('');
  $('fidelity').innerHTML = '<dt>Status</dt><dd>typesetting…</dd>';
}

const ENGINE_NAMES = { tract: 'tract', flex: 'Burn Flex', gpu: 'Burn WebGPU' };

// The comparison of conversions: one row each, newest last.
function showRuns() {
  $('engines').hidden = state.runs.length === 0;
  const sum = (pages, f) => pages.reduce((total, p) => total + f(p), 0);
  const seen = new Set();
  const rows = state.runs.map((r, i) => {
    const ocr = r.pages.filter((p) => p.origin === 'ocr');
    const ocrMs = ocr.length ? sum(ocr, (p) => p.ms) : null;
    const cold = r.engine && !seen.has(r.engine);
    if (r.engine) seen.add(r.engine);
    const tract = state.runs.filter((t) => t.engine === 'tract' && t.name === r.name).at(-1);
    const tractMs = tract && sum(tract.pages.filter((p) => p.origin === 'ocr'), (p) => p.ms);
    const ref = state.runs.find((t) => t.name === r.name && t.mode === r.mode && t.typ !== null);
    const output = r.typ === null ? '…' : ref === r ? 'reference' : r.typ === ref.typ ? '<span class="ok">same</span>' : '<span class="bad">differs</span>';
    const ms = (v) => (v === null || v === undefined ? '—' : Math.round(v).toLocaleString());
    return {
      name: r.name, ocrMs,
      html: (best) => `<tr${r === state.runs.at(-1) ? ' class="latest"' : ''}>
        <td>${esc(r.name)}</td>
        <td>${r.engine ? esc(ENGINE_NAMES[r.engine] ?? r.engine) : '<span class="hint">no OCR</span>'}</td>
        <td>${r.engine ? (cold ? 'cold' : 'warm') : ''}</td>
        <td class="num">${sum(r.pages, (p) => p.lines)}</td>
        <td class="num">${ms(r.loadMs)}</td>
        <td class="num">${ocr.length ? ms(sum(ocr, (p) => p.timing?.det ?? 0)) : '—'}</td>
        <td class="num">${ocr.length ? ms(sum(ocr, (p) => p.timing?.rec ?? 0)) : '—'}</td>
        <td class="num${best ? ' best' : ''}">${ms(ocrMs)}</td>
        <td class="num">${ocrMs && tractMs ? `${fmt(tractMs / ocrMs, 1)}×` : '—'}</td>
        <td>${output}</td></tr>`,
    };
  });
  const fastest = new Map();
  for (const row of rows) {
    if (row.ocrMs !== null && !(fastest.get(row.name) <= row.ocrMs)) fastest.set(row.name, row.ocrMs);
  }
  $('runs').querySelector('tbody').innerHTML = rows.map((row) => row.html(row.ocrMs !== null && fastest.get(row.name) === row.ocrMs)).join('');
}

function showFidelity(c) {
  const pct = c.total ? Math.round((100 * c.matched) / c.total) : 0;
  dl($('fidelity'), [
    ['Lines matched', `${c.matched} of ${c.total} (${pct}%)${state.mode === 'flow' ? '<div class="hint">In flowing layout, lines that wrap differently do not match.</div>' : ''}`],
    ['Baseline offset', `median ${fmt(c.baseline_median, 2)} pt · 90% within ${fmt(c.baseline_p90, 2)} pt`],
    ['Line start offset', `median ${fmt(c.left_median, 2)} pt`],
    ['Font size difference', `median ${fmt(c.size_median, 2)} pt`],
    ['Mismatches', `font ${c.font_mismatches} · weight ${c.weight_mismatches} · colour ${c.color_mismatches}`],
    ['Pages', `original ${c.pages_original} · Typst ${c.pages_generated}`],
  ]);
}

function showTypstMessages(text, isError) {
  const pre = $('typst-messages');
  pre.hidden = !text;
  pre.textContent = text;
  pre.className = isError ? 'bad' : '';
  if (isError) return;
  // "unknown font family: source sans pro"
  const missing = [...new Set([...text.matchAll(/unknown font family: ([^\n(]+)/g)].map((m) => m[1].trim()))];
  state.missingFonts = missing;
  const added = $('font-status').dataset.added;
  $('font-status').innerHTML = missing.length
    ? `Not available here: <strong>${missing.map(esc).join(', ')}</strong>. Typst used a fallback font, so widths and line breaks differ. Add the font files to compare with the real fonts.`
    : `All fonts named in the source are available.${added ? ` Added: ${esc(added)}.` : ''}`;
  $('local-fonts').hidden = !(missing.length && 'queryLocalFonts' in window);
}

function showPages() {
  const n = Math.max(state.originals.length, state.generated.length);
  const view = document.querySelector('.view.active').dataset.view;
  const html = [];
  for (let i = 0; i < n; i++) {
    const o = state.originals[i];
    const g = state.generated[i];
    html.push(`<figure class="pair ${view}">
      <div class="label">Page ${i + 1}</div>
      <div class="pane original">${o ? `<img src="${o}" alt="Original page ${i + 1}">` : '<div class="empty">no page</div>'}<span class="tag">Original</span></div>
      <div class="pane generated">${g ? `<img src="${g}" alt="Typst page ${i + 1}">` : '<div class="empty">no page</div>'}<span class="tag">Typst</span></div>
    </figure>`);
  }
  $('pages').innerHTML = html.join('');
  applyOpacity();
}

// ---------------------------------------------------------------- views

for (const button of document.querySelectorAll('.view')) {
  button.addEventListener('click', () => {
    document.querySelectorAll('.view').forEach((b) => b.classList.toggle('active', b === button));
    $('opacity-wrap').hidden = button.dataset.view !== 'overlay';
    for (const pair of document.querySelectorAll('.pair')) {
      pair.classList.remove('side', 'overlay', 'diff');
      pair.classList.add(button.dataset.view);
    }
  });
}
$('opacity').addEventListener('input', applyOpacity);
function applyOpacity() {
  document.documentElement.style.setProperty('--layer', $('opacity').value / 100);
}

for (const tab of document.querySelectorAll('.tab')) tab.addEventListener('click', () => selectTab(tab.dataset.tab));
function selectTab(name) {
  document.querySelectorAll('.tab').forEach((t) => t.classList.toggle('active', t.dataset.tab === name));
  $('tab-compare').hidden = name !== 'compare';
  $('tab-source').hidden = name !== 'source';
}

// ---------------------------------------------------------------- editing and fonts

$('recompile').addEventListener('click', recompile);
$('typ').addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
    e.preventDefault();
    recompile();
  }
});
function recompile() {
  if (state.busy || !state.analysis) return;
  state.typ = $('typ').value;
  $('dl-typ').href = url(new Blob([state.typ], { type: 'text/plain' }));
  run({ type: 'compile', typ: state.typ });
}

$('font-files').addEventListener('change', async (e) => {
  const files = await Promise.all([...e.target.files].map(async (f) => ({ name: f.name, data: await f.arrayBuffer() })));
  e.target.value = '';
  run({ type: 'fonts', files, typ: state.analysis ? $('typ').value : null }, files.map((f) => f.data));
});

// Chrome's Local Font Access API: read the missing families from the system.
$('local-fonts').addEventListener('click', async () => {
  try {
    const wanted = new Set(state.missingFonts.map((f) => f.toLowerCase()));
    const fonts = (await window.queryLocalFonts()).filter((f) => wanted.has(f.family.toLowerCase()));
    if (!fonts.length) {
      showError(`None of these fonts is installed: ${state.missingFonts.join(', ')}.`);
      return;
    }
    const files = await Promise.all(fonts.map(async (f) => ({ name: f.fullName, data: await (await f.blob()).arrayBuffer() })));
    run({ type: 'fonts', files, typ: $('typ').value }, files.map((f) => f.data));
  } catch (e) {
    showError(`Could not read local fonts: ${e.message}`);
  }
});
