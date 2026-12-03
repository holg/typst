//! Page rasterisation with hayro (pure Rust, so it also runs in WebAssembly).

use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};

/// An RGB page image.
pub struct Raster {
    pub width: usize,
    pub height: usize,
    /// Tightly packed RGB, 3 bytes per pixel.
    pub rgb: Vec<u8>,
    /// Pixels per PDF point.
    pub scale: f32,
}

impl Raster {
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    pub fn luma(&self, x: usize, y: usize) -> u8 {
        let [r, g, b] = self.pixel(x, y);
        ((299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000) as u8
    }

    pub fn to_image(&self) -> image::RgbImage {
        image::RgbImage::from_raw(self.width as u32, self.height as u32, self.rgb.clone())
            .expect("buffer matches dimensions")
    }

    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut out = std::io::Cursor::new(Vec::new());
        self.to_image()
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        Ok(out.into_inner())
    }
}

/// Opens a PDF for rendering.
pub fn open(bytes: Vec<u8>) -> Result<Pdf, String> {
    Pdf::new(bytes).map_err(|e| format!("cannot read PDF for rendering: {e:?}"))
}

/// Renders one page at `dpi` dots per inch on a white background.
pub fn render(pdf: &Pdf, index: usize, dpi: f32) -> Option<Raster> {
    let page = pdf.pages().get(index)?;
    let scale = dpi / 72.0;
    let cache = RenderCache::new();
    let pixmap = hayro::render(
        page,
        &cache,
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
    );
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    // The background is opaque, so premultiplied RGBA is plain RGBA here.
    let rgba = pixmap.data_as_u8_slice();
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    Some(Raster { width: w, height: h, rgb, scale })
}

/// Page count as hayro sees it.
pub fn page_count(pdf: &Pdf) -> usize {
    pdf.pages().len()
}
