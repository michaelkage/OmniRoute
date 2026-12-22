use crate::{FileModelReader, InferenceError};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const OMNI_MODEL_MAGIC: &[u8; 8] = b"OMNIMDL1";
pub const OMNI_MODEL_FORMAT: &str = "OMNI-TENSOR-1";
pub const DEFAULT_MAX_TENSOR_ELEMENTS: usize = 64 * 1024 * 1024;
const HEADER_BYTES: usize = 12;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const TENSOR_READ_CHUNK_BYTES: usize = 1024 * 1024;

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
struct TensorMetadata {
    shape: Vec<usize>,
    /// Byte offset relative to the start of the tensor payload section.
    offset: u64,
}

#[derive(Debug, Deserialize)]
struct ModelManifest {
    format: String,
    config: ModelConfig,
    tensors: BTreeMap<String, TensorMetadata>,
}

#[derive(Debug)]
pub struct LoadedModel {
    pub config: ModelConfig,
    /// Host-endian f32 tensors loaded individually through bounded chunk reads.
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
            max_file_bytes: 2 * 1024 * 1024 * 1024,
            max_tensor_elements: DEFAULT_MAX_TENSOR_ELEMENTS,
            max_tensor_count: 512,
        }
    }
}

/// Binary OMNI-TENSOR-1 layout:
/// [8-byte magic][u32 LE manifest length][JSON manifest][f32 LE tensor payloads].
/// Tensor offsets in the manifest are relative to the first payload byte.
/// The manifest and each tensor read are separately bounded; the complete
/// model file is never copied into one temporary byte vector.
pub fn load_omni_model(path: &Path, limits: ModelLoadLimits) -> Result<LoadedModel, InferenceError> {
    if limits.max_tensor_elements == 0 || limits.max_tensor_count == 0 {
        return Err(InferenceError::InvalidModel("model tensor limits must be non-zero".into()));
    }
    let mut reader = FileModelReader::open(path, limits.max_file_bytes, TENSOR_READ_CHUNK_BYTES)?;
    if reader.len() < HEADER_BYTES as u64 {
        return Err(InferenceError::InvalidModel("model file is shorter than the OMNI header".into()));
    }
    let header = reader.read_range(0, HEADER_BYTES)?;
    if &header[..8] != OMNI_MODEL_MAGIC {
        return Err(InferenceError::InvalidModel("invalid OMNI model magic".into()));
    }
    let manifest_len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if manifest_len == 0 || manifest_len > MAX_MANIFEST_BYTES {
        return Err(InferenceError::InvalidModel("manifest length is zero or exceeds 1 MiB".into()));
    }
    let payload_offset = (HEADER_BYTES as u64).checked_add(manifest_len as u64)
        .ok_or_else(|| InferenceError::InvalidModel("manifest end offset overflow".into()))?;
    if payload_offset > reader.len() {
        return Err(InferenceError::InvalidModel("manifest extends beyond model file".into()));
    }
    let manifest_bytes = reader.read_range(HEADER_BYTES as u64, manifest_len)?;
    let manifest: ModelManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| InferenceError::InvalidModel(format!("OMNI manifest parse failed: {error}")))?;
    if manifest.format != OMNI_MODEL_FORMAT {
        return Err(InferenceError::InvalidModel(format!(
            "unsupported model format {}; expected {OMNI_MODEL_FORMAT}", manifest.format
        )));
    }
    if manifest.tensors.is_empty() || manifest.tensors.len() > limits.max_tensor_count {
        return Err(InferenceError::InvalidModel("tensor count is empty or exceeds configured limit".into()));
    }
    validate_config(&manifest.config)?;

    let payload_len = reader.len() - payload_offset;
    let mut total_elements = 0usize;
    let mut tensors = BTreeMap::new();
    for (name, descriptor) in manifest.tensors {
        if name.trim().is_empty() || descriptor.shape.is_empty() {
            return Err(InferenceError::InvalidModel("tensor names and shapes must be non-empty".into()));
        }
        let elements = descriptor.shape.iter().try_fold(1usize, |count, dimension| {
            if *dimension == 0 { None } else { count.checked_mul(*dimension) }
        }).ok_or_else(|| InferenceError::InvalidModel(format!("tensor {name} has invalid or overflowing dimensions")))?;
        total_elements = total_elements.checked_add(elements)
            .ok_or_else(|| InferenceError::InvalidModel("aggregate tensor size overflow".into()))?;
        if total_elements > limits.max_tensor_elements {
            return Err(InferenceError::InvalidModel(format!(
                "aggregate tensor elements {total_elements} exceed limit {}", limits.max_tensor_elements
            )));
        }
        let tensor_bytes = elements.checked_mul(4)
            .ok_or_else(|| InferenceError::InvalidModel(format!("tensor {name} byte size overflow")))?;
        let tensor_bytes_u64 = u64::try_from(tensor_bytes)
            .map_err(|_| InferenceError::InvalidModel(format!("tensor {name} size is not addressable")))?;
        let relative_end = descriptor.offset.checked_add(tensor_bytes_u64)
            .ok_or_else(|| InferenceError::InvalidModel(format!("tensor {name} range overflows")))?;
        if relative_end > payload_len {
            return Err(InferenceError::InvalidModel(format!("tensor {name} extends beyond payload section")));
        }
        let absolute_offset = payload_offset.checked_add(descriptor.offset)
            .ok_or_else(|| InferenceError::InvalidModel(format!("tensor {name} absolute offset overflows")))?;
        let tensor = reader.read_f32_tensor(absolute_offset, descriptor.shape, TENSOR_READ_CHUNK_BYTES)?;
        tensors.insert(name, tensor.values);
    }

    Ok(LoadedModel { config: manifest.config, tensors })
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
