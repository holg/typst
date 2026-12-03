//! The PP-OCR models as Burn code: generated at build time by burn-onnx from
//! the same ONNX files the tract engine loads, weights embedded. They run on
//! Flex (CPU, SIMD) or, with the `burn-gpu` feature, on wgpu natively and
//! WebGPU in the browser.

use burn::tensor::{Device, Tensor, TensorData};
use ndarray::{Array2, Array4};

#[allow(clippy::all, unused)]
mod det {
    include!(concat!(env!("OUT_DIR"), "/ocr_models/det.rs"));
}
#[allow(clippy::all, unused)]
mod rec {
    include!(concat!(env!("OUT_DIR"), "/ocr_models/rec.rs"));
}

/// Detection and recognition on one Burn device.
pub struct BurnModels {
    det: det::Model,
    rec: rec::Model,
    device: Device,
}

impl BurnModels {
    fn on(device: Device) -> Self {
        Self {
            det: det::Model::from_embedded(&device),
            rec: rec::Model::from_embedded(&device),
            device,
        }
    }

    /// On the CPU (Flex).
    pub fn flex() -> Self {
        Self::on(Device::flex())
    }

    /// On the default GPU through wgpu (native only; the browser needs [`Self::gpu_async`]).
    #[cfg(all(feature = "burn-gpu", not(target_arch = "wasm32")))]
    pub fn gpu() -> Self {
        Self::on(Device::wgpu(burn::tensor::DeviceKind::DefaultDevice))
    }

    /// On the GPU, initialised asynchronously as the browser requires (WebGPU).
    #[cfg(feature = "burn-gpu")]
    pub async fn gpu_async() -> Result<Self, String> {
        let device = Device::wgpu_options()
            .init_async()
            .await
            .map_err(|e| format!("WebGPU: {e}"))?;
        Ok(Self::on(device))
    }

    fn input(&self, x: &Array4<f32>) -> Tensor<4> {
        let &[n, c, h, w] = x.shape() else { unreachable!("4D array") };
        let data: Vec<f32> = x.as_standard_layout().iter().copied().collect();
        Tensor::from_data(TensorData::new(data, [n, c, h, w]), &self.device)
    }

    /// `[1, 3, H, W]` → probability map `[H, W]`.
    pub async fn detect(&self, x: &Array4<f32>) -> Result<Array2<f32>, String> {
        let out = self.det.forward(self.input(x));
        let [_, _, h, w] = out.dims();
        let data =
            out.into_data_async().await.map_err(|e| format!("detection: {e:?}"))?;
        let values = data.try_to_vec::<f32>().map_err(|e| format!("detection: {e:?}"))?;
        Array2::from_shape_vec((h, w), values).map_err(|e| e.to_string())
    }

    /// `[N, 3, 48, W]` → per line and time step class probabilities
    /// (`T`, `C`, values `[N, T, C]`).
    pub async fn recognize(
        &self,
        x: &Array4<f32>,
    ) -> Result<(usize, usize, Vec<f32>), String> {
        let out = self.rec.forward(self.input(x));
        let [_, t, c] = out.dims();
        let data = out
            .into_data_async()
            .await
            .map_err(|e| format!("recognition: {e:?}"))?;
        let values =
            data.try_to_vec::<f32>().map_err(|e| format!("recognition: {e:?}"))?;
        Ok((t, c, values))
    }
}
