use crate::InferenceError;
use omni_quant::{dot_i4, PackedTensor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind { Cpu, Cuda, Metal, Vulkan }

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
pub enum DeviceRequest { Auto, Cpu, Cuda, Metal, Vulkan }

#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub values: Vec<f32>,
}

impl Tensor {
    pub fn new(shape: Vec<usize>, values: Vec<f32>) -> Result<Self, InferenceError> {
        let expected = shape.iter().try_fold(1_usize, |n, d| n.checked_mul(*d))
            .ok_or_else(|| InferenceError::InvalidModel("tensor dimensions overflow".into()))?;
        if expected != values.len() {
            return Err(InferenceError::ShapeMismatch { expected, actual: values.len() });
        }
        Ok(Self { shape, values })
    }
}

/// All device implementations must satisfy this trait. GPU crates should implement
/// it behind their own Cargo feature and must not leak driver types into this API.
pub trait ExecutionBackend: Send + Sync {
    fn capabilities(&self) -> BackendCapabilities;
    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CpuBackend;

impl ExecutionBackend for CpuBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            kind: BackendKind::Cpu,
            supports_f16: false,
            supports_i8: true,
            supports_i4: true,
            supports_streaming: true,
            device_memory_bytes: None,
        }
    }

    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError> {
        if input.values.len() != weights.elements {
            return Err(InferenceError::ShapeMismatch {
                expected: weights.elements,
                actual: input.values.len(),
            });
        }
        let value = dot_i4(weights, &input.values)
            .map_err(|err| InferenceError::InvalidModel(err.to_string()))?;
        Tensor::new(vec![1], vec![value])
    }
}

pub fn resolve_backend(request: DeviceRequest) -> Result<CpuBackend, InferenceError> {
    match request {
        DeviceRequest::Auto | DeviceRequest::Cpu => Ok(CpuBackend),
        DeviceRequest::Cuda => Err(InferenceError::BackendUnavailable(
            "CUDA adapter is not compiled into this build".into())),
        DeviceRequest::Metal => Err(InferenceError::BackendUnavailable(
            "Metal adapter is not compiled into this build".into())),
        DeviceRequest::Vulkan => Err(InferenceError::BackendUnavailable(
            "Vulkan adapter is not compiled into this build".into())),
    }
}
