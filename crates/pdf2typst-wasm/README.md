# pdf2typst-wasm: PDF → Typst in the browser

A static web page that converts a PDF into Typst source, typesets that source
with Typst, and compares the result with the original. Everything runs in the
browser tab (Rust compiled to WebAssembly). Nothing is uploaded.

1. Choose or drop a PDF.
2. Pages with text are read from the PDF: fonts, sizes, weights, colours and
   positions. Pages without text (scans) are recognised with PaddleOCR, and
   size, weight, slant and colour are measured from the pixels.
3. The analysis finds page size, margins, body text, line and paragraph
   spacing, headings, lists and named text styles. Then it writes Typst in one
   of two layouts:
   - **Flowing text**: an editable document with headings, lists, paragraphs,
     and grids for side-by-side blocks.
   - **Fixed positions**: every block placed where it was, with its original
     line breaks. This is the closest to the original.
4. Typst compiles the source to PDF. The page shows both side by side, as an
   overlay or as a difference image, along with how well the lines match
   (baseline, line start, size, font, weight and colour).
5. Download the `.typ` and the PDF, or edit the source and recompile.

The conversion itself is the `pdf2typst` crate (`crates/pdf2typst`), which
also has a command line tool:

```sh
cargo run --release -p pdf2typst -- letter.pdf -o letter.typ --mode flow
cargo run --release -p pdf2typst -- scan.pdf --models crates/pdf2typst-wasm/pdf2typst/models
cargo run --release -p pdf2typst -- compare letter.pdf letter-typst.pdf
# OCR with Burn on the GPU, and its character error rate against the original's text:
cargo run --release -p pdf2typst --features burn-gpu -- scan.pdf --models crates/pdf2typst-wasm/pdf2typst/models --engine gpu
cargo run --release -p pdf2typst --features burn-gpu -- ocr-eval scan.pdf original.pdf --models crates/pdf2typst-wasm/pdf2typst/models --engine gpu
```

## Build and run

Requirements: `rustup target add wasm32-unknown-unknown` and
[wasm-pack](https://github.com/rustwasm/wasm-pack).

```sh
cd crates/pdf2typst-wasm
./build.sh burn-gpu                          # writes pdf2typst/pkg (SIMD enabled), all three OCR engines
python3 -m http.server -d pdf2typst 8080     # open http://localhost:8080
```

`./build.sh` alone builds only the tract engine, and `./build.sh burn` adds Burn
Flex but not WebGPU.

`index.html?pdf=<url>` loads a PDF from that URL on start. `&engine=tract|flex|gpu`
picks the OCR engine, and `&runs=N` converts the PDF N times in a row. Files in
`pdf2typst/samples-local/` are not tracked by git.

## OCR models and engines

`pdf2typst/models` holds PaddleOCR PP-OCRv6 tiny text detection and recognition,
converted to ONNX (Apache-2.0, see `pdf2typst/models/README.md`). To regenerate
them, or to use the larger `small` models, run `./fetch-models.sh [tiny|small]`.
This needs Python and creates a temporary virtual environment.

The page has three OCR engines. All three read the same text.

| Engine | Runs on | Models |
| --- | --- | --- |
| tract | CPU | `det.onnx` and `rec.onnx`, downloaded when a page needs OCR |
| Burn Flex | CPU (SIMD) | compiled into the module |
| Burn WebGPU | GPU (WebGPU) | compiled into the module |

For the Burn engines, `crates/pdf2typst/build.rs` turns the ONNX files into Rust
code with burn-onnx and embeds the weights; at run time they fetch only
`dict.txt`. Switching the engine in the page converts the document again, and
the *Engine comparison* table keeps every run's times and whether its output
matches the first run.

The Burn engines build burn and cubecl from the `holg` forks; see the `[patch]`
sections at the end of the workspace `Cargo.toml`. The cubecl fork carries a
WGSL fix without which Chrome rejects some of the shaders. The stub crate
`crates/pdf2typst/stubs/tracel-llvm-bundler` keeps an LLVM dependency of burn's
CPU backend, which is never built here, out of the lockfile: it would clash with
`xz2` over `liblzma`.

## Deploying

Serve `pdf2typst/` as static files with `application/wasm` as the MIME type for
`.wasm`. Downloads: with all three engines the module is 82 MB (22.5 MB with
Brotli, 32 MB with gzip), of which the Burn model weights are 6 MB. With only
tract it is 49.6 MB (13.5 MB with Brotli, 20 MB with gzip), and the ONNX models
add 6 MB, fetched only for scans. WebGPU needs HTTPS (or localhost). No special
headers are needed (the module is single-threaded). Leave out `samples-local/`.
With nginx `brotli_static on`, ship Brotli copies next to the big files:

```sh
brotli -q 11 -k pkg/*.wasm pkg/*.js models/*.onnx models/dict.txt *.js
```

## Speed (measured on the development Mac in Chrome)

| Step | Time |
| --- | --- |
| Text PDF, per page | a few ms |
| Scanned page, OCR at 300 dpi, tract | 5–7 s |
| Scanned page, OCR at 300 dpi, Burn Flex | 3–4 s |
| Scanned page, OCR at 300 dpi, Burn WebGPU | 1.1–1.3 s (about 2 s on the first page, which compiles the shaders) |
| Typst compile + PDF export | 70–200 ms |

## Limits

- Fonts: Typst in the browser has only its bundled fonts (Libertinus Serif,
  New Computer Modern, DejaVu Sans Mono). Missing families are listed, and
  font files can be added from disk, or in Chrome from the installed fonts.
  Add bold and italic files as well, because Typst does not synthesise them.
- OCR cannot tell font families apart; sizes are within about 4%.
- Flowing layout handles one main column, side-by-side blocks and
  label/description tables. For invoices, forms and other complex layouts,
  use fixed positions.
- Images, vector graphics other than lines and filled rectangles, and math
  are not rebuilt.
