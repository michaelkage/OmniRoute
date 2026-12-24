use crate::InferenceError;
use omni_quant::PackedTensor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Cpu,
    Cuda,
    Metal,
    Vulkan,
}

#[derive(Debug, Clone, Copy)]
pub struct BackendCapabilities {
    pub kind: BackendKind,
    pub supports_f16: bool,
    pub supports_i8: bool,
    pub supports_i4: bool,
    pub supports_streaming: bool,
    pub device_memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub enum DeviceRequest {
    Auto,
    Cpu,
    Cuda,
    Metal,
    Vulkan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub values: Vec<f32>,
}

impl Tensor {
    pub fn new(shape: Vec<usize>, values: Vec<f32>) -> Result<Self, InferenceError> {
        let expected = shape
            .iter()
            .try_fold(1_usize, |count, dimension| count.checked_mul(*dimension))
            .ok_or_else(|| InferenceError::InvalidModel("tensor dimensions overflow".into()))?;
        if expected != values.len() {
            return Err(InferenceError::ShapeMismatch {
                expected,
                actual: values.len(),
            });
        }
        if values.iter().any(|value| !value.is_finite()) {
            return Err(InferenceError::InvalidModel(
                "tensor contains non-finite values".into(),
            ));
        }
        Ok(Self { shape, values })
    }

    pub fn matmul(&self, rhs: &Self) -> Result<Self, InferenceError> {
        if self.shape.len() != 2 || rhs.shape.len() != 2 || self.shape[1] != rhs.shape[0] {
            return Err(InferenceError::InvalidModel(
                "matmul requires [M,K] x [K,N] tensors".into(),
            ));
        }
        let (rows, inner, columns) = (self.shape[0], self.shape[1], rhs.shape[1]);
        let output_len = rows.checked_mul(columns).ok_or_else(|| {
            InferenceError::InvalidModel("matmul output dimensions overflow".into())
        })?;
        let mut output = vec![0.0_f32; output_len];

        for row in 0..rows {
            for index in 0..inner {
                let lhs_value = f64::from(self.values[row * inner + index]);
                for column in 0..columns {
                    let output_index = row * columns + column;
                    let value = f64::from(output[output_index])
                        + lhs_value * f64::from(rhs.values[index * columns + column]);
                    if !value.is_finite() || value.abs() > f64::from(f32::MAX) {
                        return Err(InferenceError::InvalidModel(
                            "matmul arithmetic overflow".into(),
                        ));
                    }
                    output[output_index] = value as f32;
                }
            }
        }
        Self::new(vec![rows, columns], output)
    }
}

/// Packed weights are row-major [output_features, input_features].
/// Input tensors may be [K] or batched [B,K].
pub trait ExecutionBackend: Send + Sync {
    fn capabilities(&self) -> BackendCapabilities;
    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError>;

    /// Dense f32 projection used by the transformer reference decoder. The
    /// default is a deterministic CPU implementation; accelerator backends
    /// override it to execute the projection on-device.
    fn linear_f32(
        &self,
        input: &[f32],
        weights: &[f32],
        output_features: usize,
        input_features: usize,
    ) -> Result<Vec<f32>, InferenceError> {
        let expected = output_features
            .checked_mul(input_features)
            .ok_or_else(|| InferenceError::InvalidModel("linear dimensions overflow".into()))?;
        if input_features == 0
            || output_features == 0
            || input.len() != input_features
            || weights.len() != expected
        {
            return Err(InferenceError::InvalidModel(
                "dense linear projection shape mismatch".into(),
            ));
        }
        let mut output = vec![0.0_f32; output_features];
        for row in 0..output_features {
            let mut sum = 0.0_f64;
            for column in 0..input_features {
                sum += f64::from(weights[row * input_features + column]) * f64::from(input[column]);
            }
            if !sum.is_finite() || sum.abs() > f64::from(f32::MAX) {
                return Err(InferenceError::InvalidModel(
                    "dense linear projection overflow".into(),
                ));
            }
            output[row] = sum as f32;
        }
        Ok(output)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CpuBackend;

impl ExecutionBackend for CpuBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            kind: BackendKind::Cpu,
            supports_f16: false,
            supports_i8: false,
            supports_i4: true,
            supports_streaming: true,
            device_memory_bytes: None,
        }
    }

    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError> {
        let (batch, input_features, is_vector) = match input.shape.as_slice() {
            [features] => (1, *features, true),
            [batch, features] => (*batch, *features, false),
            _ => {
                return Err(InferenceError::InvalidModel(
                    "CPU packed linear expects [K] or [B,K] input".into(),
                ));
            }
        };
        if input_features == 0 || weights.elements == 0 || weights.elements % input_features != 0 {
            return Err(InferenceError::InvalidModel(
                "packed weight count must be a positive multiple of input features".into(),
            ));
        }
        if !weights.scale.is_finite() || weights.scale <= 0.0 {
            return Err(InferenceError::InvalidModel(
                "invalid packed weight scale".into(),
            ));
        }
        if weights.zero_point != 0 {
            return Err(InferenceError::InvalidModel(
                "CPU INT4 linear currently requires symmetric zero-point-zero weights".into(),
            ));
        }
        if weights.data.len() != weights.elements.div_ceil(2) {
            return Err(InferenceError::InvalidModel(
                "invalid packed INT4 buffer length".into(),
            ));
        }

        let output_features = weights.elements / input_features;
        let output_len = batch.checked_mul(output_features).ok_or_else(|| {
            InferenceError::InvalidModel("linear output dimensions overflow".into())
        })?;
        let mut output = vec![0.0_f32; output_len];

        for batch_index in 0..batch {
            for output_index in 0..output_features {
                let mut sum = 0.0_f64;
                for input_index in 0..input_features {
                    let weight_index = output_index * input_features + input_index;
                    let packed_byte = weights.data[weight_index / 2];
                    let raw = if weight_index % 2 == 0 {
                        packed_byte & 0x0f
                    } else {
                        packed_byte >> 4
                    };
                    let quantized = if raw & 0x08 != 0 {
                        i32::from(raw) - 16
                    } else {
                        i32::from(raw)
                    };
                    let activation = input.values[batch_index * input_features + input_index];
                    sum += f64::from(quantized) * f64::from(weights.scale) * f64::from(activation);
                }
                if !sum.is_finite() || sum.abs() > f64::from(f32::MAX) {
                    return Err(InferenceError::InvalidModel(
                        "CPU linear arithmetic overflow".into(),
                    ));
                }
                output[batch_index * output_features + output_index] = sum as f32;
            }
        }

        let shape = if is_vector {
            vec![output_features]
        } else {
            vec![batch, output_features]
        };
        Tensor::new(shape, output)
    }
}

pub fn resolve_backend(request: DeviceRequest) -> Result<CpuBackend, InferenceError> {
    match request {
        DeviceRequest::Auto | DeviceRequest::Cpu => Ok(CpuBackend),
        DeviceRequest::Cuda => Err(InferenceError::BackendUnavailable(
            "CUDA adapter is not compiled into this build".into(),
        )),
        DeviceRequest::Metal => Err(InferenceError::BackendUnavailable(
            "Metal adapter is not compiled into this build".into(),
        )),
        DeviceRequest::Vulkan => Err(InferenceError::BackendUnavailable(
            "Vulkan adapter is not compiled into this build".into(),
        )),
    }
}

/// Resolves a backend without changing the always-available CPU reference path.
/// Accelerator variants are compiled only when their Cargo feature is enabled.
pub fn resolve_execution_backend(
    request: DeviceRequest,
) -> Result<Box<dyn ExecutionBackend>, InferenceError> {
    match request {
        DeviceRequest::Auto => {
            // Auto is deliberately best-effort: use an accelerator only when
            // its feature is compiled and a usable device can be initialized.
            // A missing driver/device must never make the reference CPU path
            // unavailable.
            #[cfg(feature = "cuda")]
            if let Ok(backend) = crate::CandleGpuBackend::cuda() {
                return Ok(Box::new(backend));
            }
            #[cfg(feature = "metal")]
            if let Ok(backend) = crate::CandleGpuBackend::metal() {
                return Ok(Box::new(backend));
            }
            Ok(Box::new(CpuBackend))
        }
        DeviceRequest::Cpu => Ok(Box::new(CpuBackend)),
        DeviceRequest::Cuda => {
            #[cfg(feature = "cuda")]
            {
                Ok(Box::new(crate::CandleGpuBackend::cuda()?))
            }
            #[cfg(not(feature = "cuda"))]
            {
                Err(InferenceError::BackendUnavailable(
                    "CUDA support was not compiled".into(),
                ))
            }
        }
        DeviceRequest::Metal => {
            #[cfg(feature = "metal")]
            {
                Ok(Box::new(crate::CandleGpuBackend::metal()?))
            }
            #[cfg(not(feature = "metal"))]
            {
                Err(InferenceError::BackendUnavailable(
                    "Metal support was not compiled".into(),
                ))
            }
        }
        DeviceRequest::Vulkan => Err(InferenceError::BackendUnavailable(
            "Vulkan adapter is not implemented; use CPU, CUDA or Metal".into(),
        )),
    }
}

#[cfg(test)]
mod backend_resolution_tests {
    use super::*;

    #[test]
    fn explicit_cpu_request_never_selects_an_accelerator() {
        let backend =
            resolve_execution_backend(DeviceRequest::Cpu).expect("CPU backend is always available");
        assert_eq!(backend.capabilities().kind, BackendKind::Cpu);
    }

    #[test]
    fn auto_request_always_resolves_to_a_supported_backend() {
        let backend = resolve_execution_backend(DeviceRequest::Auto)
            .expect("auto must fall back to the CPU reference backend");
        assert!(matches!(
            backend.capabilities().kind,
            BackendKind::Cpu | BackendKind::Cuda | BackendKind::Metal
        ));
    }
}

#[cfg(all(test, feature = "cuda"))]
mod cuda_auto_selection_tests {
    use super::*;

    #[test]
    fn auto_prefers_cuda_when_explicit_cuda_initialization_succeeds() {
        let explicit = resolve_execution_backend(DeviceRequest::Cuda);
        let automatic = resolve_execution_backend(DeviceRequest::Auto)
            .unwrap_or_else(|error| panic!("CPU fallback must remain available: {error}"));
        match explicit {
            Ok(_) => assert_eq!(automatic.capabilities().kind, BackendKind::Cuda),
            Err(_) => assert_eq!(automatic.capabilities().kind, BackendKind::Cpu),
        }
    }
}
