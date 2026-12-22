use crate::{BoundedFileModelLoader, InferenceError, ModelLoader};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const OMNI_MODEL_MAGIC: &str = "OMNI-TRANSFORMER-1";
pub const DEFAULT_MAX_TENSOR_ELEMENTS: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct ModelConfig {
    pub architecture: String,
    #[serde(default = "default_tokenizer_id")]
    pub tokenizer_id: String,
    pub vocab_size: usize,
    pub hidden_size: usize,
    pub intermediate_size: usize,
    pub num_heads: usize,
    pub num_layers: usize,
    pub max_sequence_length: usize,
    #[serde(default = "default_rope_theta")]
    pub rope_theta: f32,
    #[serde(default)]
    pub eos_token_id: Option<u32>,
}

fn default_rope_theta() -> f32 { 10_000.0 }
fn default_tokenizer_id() -> String { "byte".to_string() }

#[derive(Debug, Deserialize)]
struct ModelDocument {
    format: String,
    config: ModelConfig,
    tensors: BTreeMap<String, Vec<f32>>,
}

#[derive(Debug)]
pub struct LoadedModel {
    pub config: ModelConfig,
    pub tensors: BTreeMap<String, Vec<f32>>,
}

#[derive(Debug, Clone, Copy)]
pub struct ModelLoadLimits {
    pub max_file_bytes: u64,
    pub max_tensor_elements: usize,
    pub max_tensor_count: usize,
}

impl Default for ModelLoadLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 64 * 1024 * 1024,
            max_tensor_elements: DEFAULT_MAX_TENSOR_ELEMENTS,
            max_tensor_count: 256,
        }
    }
}

/// Loads the versioned, UTF-8 OMNI tensor-container format. The file size,
/// tensor count and aggregate element count are checked before model use.
pub fn load_omni_model(path: &Path, limits: ModelLoadLimits) -> Result<LoadedModel, InferenceError> {
    if limits.max_tensor_elements == 0 || limits.max_tensor_count == 0 {
        return Err(InferenceError::InvalidModel("model tensor limits must be non-zero".into()));
    }
    let file = BoundedFileModelLoader::new(limits.max_file_bytes).load(path)?;
    let document: ModelDocument = serde_json::from_slice(&file.bytes)
        .map_err(|error| InferenceError::InvalidModel(format!("OMNI manifest parse failed: {error}")))?;
    if document.format != OMNI_MODEL_MAGIC {
        return Err(InferenceError::InvalidModel(format!(
            "unsupported model format {}; expected {OMNI_MODEL_MAGIC}", document.format
        )));
    }
    if document.tensors.is_empty() || document.tensors.len() > limits.max_tensor_count {
        return Err(InferenceError::InvalidModel("tensor count is empty or exceeds configured limit".into()));
    }
    let mut total = 0usize;
    for (name, values) in &document.tensors {
        if name.is_empty() || values.is_empty() {
            return Err(InferenceError::InvalidModel("tensor names and values must be non-empty".into()));
        }
        if values.iter().any(|value| !value.is_finite()) {
            return Err(InferenceError::InvalidModel(format!("tensor {name} contains non-finite values")));
        }
        total = total.checked_add(values.len())
            .ok_or_else(|| InferenceError::InvalidModel("aggregate tensor size overflow".into()))?;
        if total > limits.max_tensor_elements {
            return Err(InferenceError::InvalidModel(format!(
                "aggregate tensor elements {total} exceed limit {}", limits.max_tensor_elements
            )));
        }
    }
    validate_config(&document.config)?;
    Ok(LoadedModel { config: document.config, tensors: document.tensors })
}

fn validate_config(config: &ModelConfig) -> Result<(), InferenceError> {
    if !matches!(config.architecture.as_str(), "omni_transformer" | "llama") {
        return Err(InferenceError::InvalidModel(format!("unsupported architecture: {}", config.architecture)));
    }
    if config.tokenizer_id.trim().is_empty() {
        return Err(InferenceError::InvalidModel("tokenizer_id must not be empty".into()));
    }
    if config.vocab_size < 2 || config.hidden_size == 0 || config.intermediate_size == 0
        || config.num_heads == 0 || config.num_layers == 0 || config.max_sequence_length == 0
    {
        return Err(InferenceError::InvalidModel("model dimensions must be non-zero and vocabulary >= 2".into()));
    }
    if config.hidden_size % config.num_heads != 0 || (config.hidden_size / config.num_heads) % 2 != 0 {
        return Err(InferenceError::InvalidModel("hidden size must divide evenly into heads with even head dimensions".into()));
    }
    if !config.rope_theta.is_finite() || config.rope_theta <= 1.0 {
        return Err(InferenceError::InvalidModel("rope_theta must be finite and greater than one".into()));
    }
    if config.eos_token_id.is_some_and(|id| id as usize >= config.vocab_size) {
        return Err(InferenceError::InvalidModel("EOS token ID is outside vocabulary".into()));
    }
    Ok(())
}
