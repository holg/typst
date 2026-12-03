//! With the `burn` feature: converts the PP-OCR detection and recognition
//! models (ONNX) into Burn code and weights (burn-onnx), embedded in the
//! crate. The models are those the web demo serves
//! (`../pdf2typst-wasm/pdf2typst/models`), or `$PDF2TYPST_BURN_MODELS`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PDF2TYPST_BURN_MODELS");
    #[cfg(feature = "burn")]
    burn::generate();
}

#[cfg(feature = "burn")]
mod burn {
    use burn_onnx::{LoadStrategy, ModelGen};

    pub fn generate() {
        let dir = std::env::var("PDF2TYPST_BURN_MODELS").unwrap_or_else(|_| {
            format!("{}/../pdf2typst-wasm/pdf2typst/models", env!("CARGO_MANIFEST_DIR"))
        });
        for name in ["det", "rec"] {
            let path = format!("{dir}/{name}.onnx");
            println!("cargo:rerun-if-changed={path}");
            ModelGen::new()
                .input(&path)
                .out_dir("ocr_models/")
                .load_strategy(LoadStrategy::Embedded)
                .run_from_script();
        }
    }
}
