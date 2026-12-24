use crate::model_format::LoadedModel;
use crate::{CpuBackend, ExecutionBackend, InferenceError, TokenDecoder, TransformerDecoder};
use std::collections::HashMap;

pub type DecoderFactory = fn(
    LoadedModel,
    usize,
    Box<dyn ExecutionBackend>,
) -> Result<Box<dyn TokenDecoder>, InferenceError>;

/// Explicit architecture dispatch. Unknown architecture IDs fail closed;
/// deployments can register additional implementations without editing the
/// model parser or worker protocol.
#[derive(Default)]
pub struct ArchitectureRegistry {
    factories: HashMap<String, DecoderFactory>,
}

impl ArchitectureRegistry {
    pub fn new() -> Self {
        let mut registry = Self::default();
        registry.register("omni_transformer", build_transformer);
        registry.register("llama", build_transformer);
        registry
    }

    pub fn register(&mut self, architecture: impl Into<String>, factory: DecoderFactory) {
        self.factories.insert(architecture.into(), factory);
    }

    pub fn supports(&self, architecture: &str) -> bool {
        self.factories.contains_key(architecture)
    }

    pub fn build(
        &self,
        model: LoadedModel,
        kv_cache_bytes: usize,
    ) -> Result<Box<dyn TokenDecoder>, InferenceError> {
        self.build_with_backend(model, kv_cache_bytes, Box::new(CpuBackend))
    }

    pub fn build_with_backend(
        &self,
        model: LoadedModel,
        kv_cache_bytes: usize,
        backend: Box<dyn ExecutionBackend>,
    ) -> Result<Box<dyn TokenDecoder>, InferenceError> {
        let architecture = model.config.architecture.clone();
        let factory = self.factories.get(&architecture).ok_or_else(|| {
            InferenceError::InvalidModel(format!(
                "no decoder registered for architecture {architecture}"
            ))
        })?;
        factory(model, kv_cache_bytes, backend)
    }
}

fn build_transformer(
    model: LoadedModel,
    kv_cache_bytes: usize,
    backend: Box<dyn ExecutionBackend>,
) -> Result<Box<dyn TokenDecoder>, InferenceError> {
    Ok(Box::new(TransformerDecoder::from_model_with_backend(
        model,
        kv_cache_bytes,
        backend,
    )?))
}
