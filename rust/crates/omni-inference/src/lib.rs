//! Backend-neutral inference contracts and a small CPU reference implementation.

mod backend;
mod model;
mod stream;

pub use backend::{BackendCapabilities, BackendKind, CpuBackend, DeviceRequest, ExecutionBackend, Tensor};
pub use model::{ModelFile, ModelLoader, Tokenizer};
pub use stream::{GenerationConfig, GenerationEvent, TokenGenerator};

use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Debug)]
pub enum InferenceError {
    Io(std::io::Error),
    InvalidModel(String),
    BackendUnavailable(String),
    ShapeMismatch { expected: usize, actual: usize },
    Cancelled,
}

impl Display for InferenceError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "model I/O error: {err}"),
            Self::InvalidModel(message) => write!(f, "invalid model: {message}"),
            Self::BackendUnavailable(message) => write!(f, "backend unavailable: {message}"),
            Self::ShapeMismatch { expected, actual } =>
                write!(f, "tensor shape mismatch: expected {expected}, got {actual}"),
            Self::Cancelled => write!(f, "generation cancelled"),
        }
    }
}

impl Error for InferenceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self { Self::Io(err) => Some(err), _ => None }
    }
}

impl From<std::io::Error> for InferenceError {
    fn from(value: std::io::Error) -> Self { Self::Io(value) }
}
