//! Backend-neutral inference contracts and a small CPU reference implementation.

mod architecture;
mod autoregressive;
mod backend;
#[cfg(any(feature = "cuda", feature = "metal"))]
mod gpu;
pub mod metrics;
mod model;
mod model_format;
mod model_reader;
mod stream;
mod tokenizer;
mod transformer;

pub use architecture::{ArchitectureRegistry, DecoderFactory};
pub use autoregressive::{AutoregressiveGreedyGenerator, TokenDecoder};
pub use backend::{
    resolve_backend, resolve_execution_backend, BackendCapabilities, BackendKind, CpuBackend,
    DeviceRequest, ExecutionBackend, Tensor,
};
#[cfg(any(feature = "cuda", feature = "metal"))]
pub use gpu::CandleGpuBackend;
pub use model::{
    BoundedFileModelLoader, FileModelLoader, ModelFile, ModelLoader, Tokenizer,
    DEFAULT_MAX_MODEL_BYTES,
};
pub use model_format::{
    load_omni_model, load_safetensors_model, LoadedModel, ModelConfig, ModelLoadLimits,
    SAFETENSORS_CONFIG_METADATA_KEY,
};
pub use model_reader::{FileModelReader, TensorDescriptor};
pub use stream::{
    CancellationToken, EventSink, GenerationConfig, GenerationEvent, GreedyReferenceGenerator,
    SyncChannelEventSink, TokenGenerator,
};
#[cfg(feature = "hf-tokenizers")]
pub use tokenizer::HuggingFaceTokenizer;
pub use tokenizer::{ByteTokenizer, TokenizerRegistry};
pub use transformer::TransformerDecoder;

use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Debug)]
pub enum InferenceError {
    Io(std::io::Error),
    InvalidModel(String),
    ModelTooLarge { limit: u64, actual: u64 },
    BackendUnavailable(String),
    ShapeMismatch { expected: usize, actual: usize },
    Cancelled,
    OutputClosed,
}

impl Display for InferenceError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "model I/O error: {err}"),
            Self::InvalidModel(message) => write!(f, "invalid model: {message}"),
            Self::ModelTooLarge { limit, actual } => write!(
                f,
                "model file is too large: limit {limit} bytes, got at least {actual} bytes"
            ),
            Self::BackendUnavailable(message) => write!(f, "backend unavailable: {message}"),
            Self::ShapeMismatch { expected, actual } => write!(
                f,
                "tensor shape mismatch: expected {expected}, got {actual}"
            ),
            Self::Cancelled => write!(f, "generation cancelled"),
            Self::OutputClosed => write!(f, "generation output receiver closed"),
        }
    }
}

impl Error for InferenceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for InferenceError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
