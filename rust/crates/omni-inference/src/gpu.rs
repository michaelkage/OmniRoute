//! Optional Candle-backed GPU execution. INT4 weights are unpacked once per
//! forward call and matmul is executed on the selected accelerator. The CPU
//! backend remains the zero-dependency reference and is always available.

use crate::{BackendCapabilities, BackendKind, ExecutionBackend, InferenceError, Tensor};
use candle_core::{Device, Tensor as CandleTensor};
use omni_quant::PackedTensor;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct CandleGpuBackend {
    kind: BackendKind,
    device: Arc<Device>,
}

impl CandleGpuBackend {
    #[cfg(feature = "cuda")]
    pub fn cuda() -> Result<Self, InferenceError> {
        let device = Device::new_cuda(0).map_err(|error| {
            InferenceError::BackendUnavailable(format!("CUDA device 0 unavailable: {error}"))
        })?;
        Ok(Self {
            kind: BackendKind::Cuda,
            device: Arc::new(device),
        })
    }

    #[cfg(feature = "metal")]
    pub fn metal() -> Result<Self, InferenceError> {
        let device = Device::new_metal(0).map_err(|error| {
            InferenceError::BackendUnavailable(format!("Metal device 0 unavailable: {error}"))
        })?;
        Ok(Self {
            kind: BackendKind::Metal,
            device: Arc::new(device),
        })
    }

    fn device(&self) -> &Device {
        self.device.as_ref()
    }
}

impl ExecutionBackend for CandleGpuBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            kind: self.kind,
            supports_f16: false,
            supports_i8: false,
            // The GPU adapter currently dequantizes packed INT4 to f32 before
            // upload; it does not claim native low-bit matrix instructions.
            supports_i4: false,
            supports_streaming: true,
            device_memory_bytes: None,
        }
    }

    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError> {
        let (batch, input_features, vector_input) = match input.shape.as_slice() {
            [features] => (1, *features, true),
            [batch, features] => (*batch, *features, false),
            _ => {
                return Err(InferenceError::InvalidModel(
                    "GPU linear expects [K] or [B,K] input".into(),
                ))
            }
        };
        if input_features == 0
            || batch == 0
            || weights.elements == 0
            || weights.elements % input_features != 0
        {
            return Err(InferenceError::InvalidModel(
                "GPU linear tensor dimensions are invalid".into(),
            ));
        }
        if !weights.scale.is_finite() || weights.scale <= 0.0 || weights.zero_point != 0 {
            return Err(InferenceError::InvalidModel(
                "GPU INT4 weights require a positive scale and zero point zero".into(),
            ));
        }
        if weights.data.len() != weights.elements.div_ceil(2) {
            return Err(InferenceError::InvalidModel(
                "GPU INT4 packed buffer length is invalid".into(),
            ));
        }

        let output_features = weights.elements / input_features;
        let mut dense_weights = Vec::with_capacity(weights.elements);
        for index in 0..weights.elements {
            let packed = weights.data[index / 2];
            let nibble = if index % 2 == 0 {
                packed & 0x0f
            } else {
                packed >> 4
            };
            let signed = if nibble & 0x08 != 0 {
                i32::from(nibble) - 16
            } else {
                i32::from(nibble)
            };
            dense_weights.push(signed as f32 * weights.scale);
        }

        let device = self.device();
        let lhs = CandleTensor::from_vec(input.values.clone(), (batch, input_features), device)
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU input upload failed: {error}"))
            })?;
        let rhs = CandleTensor::from_vec(dense_weights, (output_features, input_features), device)
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU weight upload failed: {error}"))
            })?;
        let rhs_transposed = rhs.t().map_err(|error| {
            InferenceError::BackendUnavailable(format!("GPU weight transpose failed: {error}"))
        })?;
        let output = lhs.matmul(&rhs_transposed).map_err(|error| {
            InferenceError::BackendUnavailable(format!("GPU matrix multiplication failed: {error}"))
        })?;
        let values = output
            .flatten_all()
            .and_then(|flat| flat.to_vec1::<f32>())
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU result download failed: {error}"))
            })?;
        let shape = if vector_input {
            vec![output_features]
        } else {
            vec![batch, output_features]
        };
        Tensor::new(shape, values)
    }
    fn linear_f32(
        &self,
        input: &[f32],
        weights: &[f32],
        output_features: usize,
        input_features: usize,
    ) -> Result<Vec<f32>, InferenceError> {
        let expected = output_features.checked_mul(input_features).ok_or_else(|| {
            InferenceError::InvalidModel("GPU projection dimensions overflow".into())
        })?;
        if input_features == 0
            || output_features == 0
            || input.len() != input_features
            || weights.len() != expected
        {
            return Err(InferenceError::InvalidModel(
                "GPU dense projection shape mismatch".into(),
            ));
        }
        let device = self.device();
        let lhs = CandleTensor::from_vec(input.to_vec(), (1, input_features), &device).map_err(
            |error| {
                InferenceError::BackendUnavailable(format!("GPU activation upload failed: {error}"))
            },
        )?;
        let rhs =
            CandleTensor::from_vec(weights.to_vec(), (output_features, input_features), &device)
                .map_err(|error| {
                    InferenceError::BackendUnavailable(format!("GPU weight upload failed: {error}"))
                })?;
        let output = lhs
            .matmul(&rhs.t().map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU transpose failed: {error}"))
            })?)
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU projection failed: {error}"))
            })?;
        output
            .flatten_all()
            .and_then(|flat| flat.to_vec1::<f32>())
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!(
                    "GPU projection download failed: {error}"
                ))
            })
    }
}
