use crate::{FileModelReader, InferenceError};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const SAFETENSORS_CONFIG_METADATA_KEY: &str = "omni.config";
pub const DEFAULT_MAX_TENSOR_ELEMENTS: usize = 64 * 1024 * 1024;
const HEADER_PREFIX_BYTES: usize = 8;
const MAX_HEADER_BYTES: usize = 1024 * 1024;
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
    /// Number of key/value heads. Zero in legacy omni.config means `num_heads`.
    #[serde(default)]
    pub num_key_value_heads: usize,
    pub num_layers: usize,
    pub max_sequence_length: usize,
    #[serde(default = "default_rope_theta")]
    pub rope_theta: f32,
    #[serde(default = "default_rms_norm_eps")]
    pub rms_norm_eps: f32,
    #[serde(default)]
    pub eos_token_id: Option<u32>,
    #[serde(default)]
    pub tie_word_embeddings: bool,
}

fn default_rope_theta() -> f32 {
    10_000.0
}
fn default_rms_norm_eps() -> f32 {
    1.0e-5
}
fn default_tokenizer_id() -> String {
    "byte".to_string()
}

#[derive(Debug, Deserialize)]
struct TensorMetadata {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

#[derive(Debug)]
pub struct LoadedModel {
    pub config: ModelConfig,
    /// Host-endian f32 tensors decoded individually through bounded range reads.
    pub tensors: BTreeMap<String, Vec<f32>>,
    pub tensor_shapes: BTreeMap<String, Vec<usize>>,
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

/// Loads standard Hugging Face Safetensors files. OmniRoute-specific model
/// architecture metadata is stored in the standard __metadata__ map under
/// "omni.config". F32, F16 and BF16 tensors are converted to host f32.
pub fn load_safetensors_model(
    path: &Path,
    limits: ModelLoadLimits,
) -> Result<LoadedModel, InferenceError> {
    if path.file_name().and_then(|name| name.to_str()) == Some("model.safetensors.index.json") {
        return load_sharded_safetensors_model(path, limits);
    }
    load_single_safetensors_model(path, limits)
}

fn load_single_safetensors_model(
    path: &Path,
    limits: ModelLoadLimits,
) -> Result<LoadedModel, InferenceError> {
    if limits.max_tensor_elements == 0 || limits.max_tensor_count == 0 {
        return Err(InferenceError::InvalidModel(
            "model tensor limits must be non-zero".into(),
        ));
    }
    let mut reader = FileModelReader::open(path, limits.max_file_bytes, TENSOR_READ_CHUNK_BYTES)?;
    if reader.len() < HEADER_PREFIX_BYTES as u64 {
        return Err(InferenceError::InvalidModel(
            "Safetensors file is shorter than its header prefix".into(),
        ));
    }
    let prefix = reader.read_range(0, HEADER_PREFIX_BYTES)?;
    let header_len = u64::from_le_bytes([
        prefix[0], prefix[1], prefix[2], prefix[3], prefix[4], prefix[5], prefix[6], prefix[7],
    ]);
    let header_len = usize::try_from(header_len).map_err(|_| {
        InferenceError::InvalidModel("Safetensors header length is not addressable".into())
    })?;
    if header_len == 0 || header_len > MAX_HEADER_BYTES {
        return Err(InferenceError::InvalidModel(
            "Safetensors header is empty or exceeds 1 MiB".into(),
        ));
    }
    let data_start = (HEADER_PREFIX_BYTES as u64)
        .checked_add(header_len as u64)
        .ok_or_else(|| InferenceError::InvalidModel("Safetensors data offset overflow".into()))?;
    if data_start > reader.len() {
        return Err(InferenceError::InvalidModel(
            "Safetensors header extends beyond file".into(),
        ));
    }
    let header_bytes = reader.read_range(HEADER_PREFIX_BYTES as u64, header_len)?;
    let header: Value = serde_json::from_slice(&header_bytes).map_err(|error| {
        InferenceError::InvalidModel(format!("Safetensors header JSON is invalid: {error}"))
    })?;
    let root = header.as_object().ok_or_else(|| {
        InferenceError::InvalidModel("Safetensors header must be a JSON object".into())
    })?;
    let metadata = root.get("__metadata__").and_then(Value::as_object);
    let config = if let Some(config_json) = metadata
        .and_then(|metadata| metadata.get(SAFETENSORS_CONFIG_METADATA_KEY))
        .and_then(Value::as_str)
    {
        serde_json::from_str::<ModelConfig>(config_json).map_err(|error| {
            InferenceError::InvalidModel(format!("model config metadata is invalid: {error}"))
        })?
    } else {
        load_hugging_face_config(path)?
    };
    validate_config(&config)?;

    let mut descriptors = BTreeMap::new();
    let mut ignored_tensors = BTreeSet::new();
    for (name, value) in root {
        if name == "__metadata__" {
            continue;
        }
        let is_rotary_buffer = name.contains(".rotary_emb.");
        if is_rotary_buffer {
            ignored_tensors.insert(name.clone());
        }
        let descriptor: TensorMetadata =
            serde_json::from_value(value.clone()).map_err(|error| {
                InferenceError::InvalidModel(format!(
                    "tensor descriptor {name} is invalid: {error}"
                ))
            })?;
        let canonical_name = if config.tokenizer_id == "hf-tokenizer-json" {
            if is_rotary_buffer {
                name.clone()
            } else {
                map_hugging_face_tensor_name(name).ok_or_else(|| {
                    InferenceError::InvalidModel(format!(
                        "unsupported Hugging Face Llama tensor {name}; refusing to ignore checkpoint weights"
                    ))
                })?
            }
        } else {
            map_hugging_face_tensor_name(name).unwrap_or_else(|| name.clone())
        };
        if descriptors
            .insert(canonical_name.clone(), descriptor)
            .is_some()
        {
            return Err(InferenceError::InvalidModel(format!(
                "multiple checkpoint tensors map to {canonical_name}"
            )));
        }
    }
    if descriptors.is_empty() || descriptors.len() > limits.max_tensor_count {
        return Err(InferenceError::InvalidModel(
            "tensor count is empty or exceeds configured limit".into(),
        ));
    }

    let payload_len = reader.len() - data_start;
    let mut total_elements = 0usize;
    let mut ranges = Vec::with_capacity(descriptors.len());
    for (name, descriptor) in &descriptors {
        if name.trim().is_empty() || descriptor.shape.is_empty() {
            return Err(InferenceError::InvalidModel(
                "tensor names and shapes must be non-empty".into(),
            ));
        }
        let elements = descriptor
            .shape
            .iter()
            .try_fold(1usize, |count, dimension| {
                if *dimension == 0 {
                    None
                } else {
                    count.checked_mul(*dimension)
                }
            })
            .ok_or_else(|| {
                InferenceError::InvalidModel(format!(
                    "tensor {name} has invalid or overflowing dimensions"
                ))
            })?;
        total_elements = total_elements
            .checked_add(elements)
            .ok_or_else(|| InferenceError::InvalidModel("aggregate tensor size overflow".into()))?;
        if total_elements > limits.max_tensor_elements {
            return Err(InferenceError::InvalidModel(format!(
                "aggregate tensor elements {total_elements} exceed limit {}",
                limits.max_tensor_elements
            )));
        }
        let element_bytes = dtype_width(&descriptor.dtype)?;
        let expected_bytes = elements.checked_mul(element_bytes).ok_or_else(|| {
            InferenceError::InvalidModel(format!("tensor {name} byte size overflow"))
        })?;
        let start = descriptor.data_offsets[0];
        let end = descriptor.data_offsets[1];
        if end < start || end - start != expected_bytes as u64 || end > payload_len {
            return Err(InferenceError::InvalidModel(format!(
                "tensor {name} has invalid data offsets"
            )));
        }
        ranges.push((start, end, name.clone()));
    }
    ranges.sort_unstable_by_key(|range| range.0);
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(InferenceError::InvalidModel(format!(
                "tensor data ranges overlap: {} and {}",
                pair[0].2, pair[1].2
            )));
        }
    }

    let mut tensors = BTreeMap::new();
    let mut tensor_shapes = BTreeMap::new();
    for (name, descriptor) in descriptors {
        if ignored_tensors.contains(&name) {
            continue;
        }
        let start = data_start
            .checked_add(descriptor.data_offsets[0])
            .ok_or_else(|| {
                InferenceError::InvalidModel(format!("tensor {name} absolute offset overflow"))
            })?;
        let values = read_tensor_f32(&mut reader, start, &descriptor)?;
        tensor_shapes.insert(name.clone(), descriptor.shape);
        tensors.insert(name, values);
    }
    if !tensors.contains_key("output.weight") && config.tie_word_embeddings {
        if let Some(embedding) = tensors.get("tok_embeddings.weight").cloned() {
            let expanded_elements =
                total_elements.checked_add(embedding.len()).ok_or_else(|| {
                    InferenceError::InvalidModel(
                        "tied embedding alias element count overflow".into(),
                    )
                })?;
            if expanded_elements > limits.max_tensor_elements {
                return Err(InferenceError::InvalidModel(format!(
                    "tied embedding alias would exceed tensor element limit {}",
                    limits.max_tensor_elements
                )));
            }
            let shape = tensor_shapes
                .get("tok_embeddings.weight")
                .cloned()
                .ok_or_else(|| {
                    InferenceError::InvalidModel("tied embedding tensor shape is missing".into())
                })?;
            tensors.insert("output.weight".into(), embedding);
            tensor_shapes.insert("output.weight".into(), shape);
        }
    }
    Ok(LoadedModel {
        config,
        tensors,
        tensor_shapes,
    })
}

/// Read the standard Hugging Face config.json beside the checkpoint. The
/// current decoder accepts dense multi-head Llama layouts; GQA is rejected.
fn load_hugging_face_config(model_path: &Path) -> Result<ModelConfig, InferenceError> {
    let model_directory = model_path.parent().ok_or_else(|| {
        InferenceError::InvalidModel("checkpoint path has no parent directory".into())
    })?;
    let model_directory = std::fs::canonicalize(model_directory)?;
    let config_path = std::fs::canonicalize(model_path.with_file_name("config.json"))?;
    if !config_path.starts_with(model_directory) {
        return Err(InferenceError::InvalidModel(
            "config.json resolves outside the checkpoint directory".into(),
        ));
    }
    let file = std::fs::File::open(&config_path)?;
    let mut bytes = Vec::new();
    file.take(MAX_HEADER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_HEADER_BYTES {
        return Err(InferenceError::InvalidModel(
            "Hugging Face config.json exceeds 1 MiB".into(),
        ));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        InferenceError::InvalidModel(format!("Hugging Face config.json is invalid: {error}"))
    })?;
    let model_type = value
        .get("model_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    if model_type != "llama" {
        return Err(InferenceError::InvalidModel(format!(
            "Hugging Face model_type {model_type:?} is not supported by the Llama decoder"
        )));
    }
    if value
        .get("rope_scaling")
        .is_some_and(|scaling| !scaling.is_null())
    {
        return Err(InferenceError::InvalidModel(
            "Hugging Face Llama rope_scaling variants are not yet supported".into(),
        ));
    }
    let hidden_act = value
        .get("hidden_act")
        .and_then(Value::as_str)
        .unwrap_or("silu");
    if hidden_act != "silu" {
        return Err(InferenceError::InvalidModel(format!(
            "Hugging Face Llama activation {hidden_act:?} is unsupported; expected silu"
        )));
    }
    if value.get("attention_bias").and_then(Value::as_bool) == Some(true)
        || value.get("mlp_bias").and_then(Value::as_bool) == Some(true)
    {
        return Err(InferenceError::InvalidModel(
            "Hugging Face Llama bias projections are not supported".into(),
        ));
    }
    let number = |key: &str| -> Result<usize, InferenceError> {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|number| usize::try_from(number).ok())
            .filter(|number| *number > 0)
            .ok_or_else(|| {
                InferenceError::InvalidModel(format!(
                    "Hugging Face config field {key} is missing or invalid"
                ))
            })
    };
    let num_heads = number("num_attention_heads")?;
    let kv_heads = value
        .get("num_key_value_heads")
        .and_then(Value::as_u64)
        .and_then(|number| usize::try_from(number).ok())
        .unwrap_or(num_heads);
    if kv_heads == 0 || kv_heads > num_heads || num_heads % kv_heads != 0 {
        return Err(InferenceError::InvalidModel(
            "num_key_value_heads must be positive, no greater than num_attention_heads, and divide it evenly".into()
        ));
    }
    let eos_token_id = value
        .get("eos_token_id")
        .and_then(Value::as_u64)
        .and_then(|id| u32::try_from(id).ok());
    Ok(ModelConfig {
        architecture: "llama".into(),
        tokenizer_id: "hf-tokenizer-json".into(),
        vocab_size: number("vocab_size")?,
        hidden_size: number("hidden_size")?,
        intermediate_size: number("intermediate_size")?,
        num_heads,
        num_key_value_heads: kv_heads,
        num_layers: number("num_hidden_layers")?,
        max_sequence_length: value
            .get("max_position_embeddings")
            .and_then(Value::as_u64)
            .and_then(|number| usize::try_from(number).ok())
            .filter(|number| *number > 0)
            .unwrap_or(2048),
        rope_theta: value
            .get("rope_theta")
            .and_then(Value::as_f64)
            .map(|theta| theta as f32)
            .unwrap_or_else(default_rope_theta),
        rms_norm_eps: value
            .get("rms_norm_eps")
            .and_then(Value::as_f64)
            .map(|epsilon| epsilon as f32)
            .unwrap_or(1.0e-6),
        eos_token_id,
        tie_word_embeddings: value
            .get("tie_word_embeddings")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Canonicalize common Transformers LlamaForCausalLM tensor names.
fn map_hugging_face_tensor_name(name: &str) -> Option<String> {
    match name {
        "model.embed_tokens.weight" => return Some("tok_embeddings.weight".into()),
        "model.norm.weight" => return Some("norm.weight".into()),
        "lm_head.weight" => return Some("output.weight".into()),
        _ => {}
    }
    let rest = name.strip_prefix("model.layers.")?;
    let (index, suffix) = rest.split_once('.')?;
    if index.parse::<usize>().is_err() {
        return None;
    }
    let mapped = match suffix {
        "input_layernorm.weight" => "attention_norm.weight",
        "self_attn.q_proj.weight" => "attention.wq.weight",
        "self_attn.k_proj.weight" => "attention.wk.weight",
        "self_attn.v_proj.weight" => "attention.wv.weight",
        "self_attn.o_proj.weight" => "attention.wo.weight",
        "post_attention_layernorm.weight" => "ffn_norm.weight",
        "mlp.gate_proj.weight" => "feed_forward.w1.weight",
        "mlp.down_proj.weight" => "feed_forward.w2.weight",
        "mlp.up_proj.weight" => "feed_forward.w3.weight",
        _ => return None,
    };
    Some(format!("layers.{index}.{mapped}"))
}

/// Load a standard Hugging Face sharded Safetensors checkpoint. The index is
/// treated as an untrusted manifest: paths are confined to the checkpoint
/// directory and aggregate shard/tensor budgets are enforced before merging.
fn load_sharded_safetensors_model(
    index_path: &Path,
    limits: ModelLoadLimits,
) -> Result<LoadedModel, InferenceError> {
    if limits.max_tensor_elements == 0 || limits.max_tensor_count == 0 {
        return Err(InferenceError::InvalidModel(
            "model tensor limits must be non-zero".into(),
        ));
    }
    let directory = std::fs::canonicalize(index_path.parent().ok_or_else(|| {
        InferenceError::InvalidModel("sharded checkpoint index has no parent directory".into())
    })?)?;
    let canonical_index = std::fs::canonicalize(index_path)?;
    if !canonical_index.starts_with(&directory) {
        return Err(InferenceError::InvalidModel(
            "Safetensors index resolves outside the checkpoint directory".into(),
        ));
    }
    let index_size = std::fs::metadata(&canonical_index)?.len();
    if index_size == 0 || index_size > MAX_HEADER_BYTES as u64 {
        return Err(InferenceError::InvalidModel(
            "Safetensors index is empty or exceeds 1 MiB".into(),
        ));
    }
    let mut index_bytes = Vec::with_capacity(index_size as usize);
    std::fs::File::open(&canonical_index)?
        .take(MAX_HEADER_BYTES as u64 + 1)
        .read_to_end(&mut index_bytes)?;
    if index_bytes.len() as u64 != index_size {
        return Err(InferenceError::InvalidModel(
            "Safetensors index changed while being read".into(),
        ));
    }
    let index: Value = serde_json::from_slice(&index_bytes).map_err(|error| {
        InferenceError::InvalidModel(format!("Safetensors index JSON is invalid: {error}"))
    })?;
    let weight_map = index
        .get("weight_map")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            InferenceError::InvalidModel(
                "Safetensors index must contain an object named weight_map".into(),
            )
        })?;
    if weight_map.is_empty() || weight_map.len() > limits.max_tensor_count {
        return Err(InferenceError::InvalidModel(
            "Safetensors index tensor count is empty or exceeds configured limit".into(),
        ));
    }

    let mut shard_tensors = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for (tensor_name, shard_value) in weight_map {
        if tensor_name.trim().is_empty() {
            return Err(InferenceError::InvalidModel(
                "Safetensors index contains an empty tensor name".into(),
            ));
        }
        let shard = shard_value
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                InferenceError::InvalidModel(format!(
                    "Safetensors index shard for tensor {tensor_name} is invalid"
                ))
            })?;
        let relative = Path::new(shard);
        if relative.is_absolute()
            || relative.components().count() != 1
            || relative
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return Err(InferenceError::InvalidModel(format!(
                "Safetensors shard path {shard:?} is not a safe relative path"
            )));
        }
        let canonical_shard = std::fs::canonicalize(directory.join(relative)).map_err(|error| {
            InferenceError::InvalidModel(format!(
                "Safetensors shard {shard:?} cannot be resolved: {error}"
            ))
        })?;
        if !canonical_shard.starts_with(&directory) || !canonical_shard.is_file() {
            return Err(InferenceError::InvalidModel(format!(
                "Safetensors shard {shard:?} resolves outside the checkpoint directory or is not a file"
            )));
        }
        shard_tensors
            .entry(canonical_shard)
            .or_default()
            .insert(tensor_name.clone());
    }
    if shard_tensors.len() > 64 {
        return Err(InferenceError::InvalidModel(
            "Safetensors checkpoint exceeds the 64-shard safety limit".into(),
        ));
    }

    let mut aggregate_file_bytes = index_size;
    let mut aggregate_elements = 0usize;
    let mut aggregate_tensor_count = 0usize;
    let mut merged: Option<LoadedModel> = None;

    for (shard_path, expected_names) in shard_tensors {
        let shard_size = std::fs::metadata(&shard_path)?.len();
        aggregate_file_bytes = aggregate_file_bytes
            .checked_add(shard_size)
            .ok_or_else(|| {
                InferenceError::InvalidModel("aggregate checkpoint byte size overflow".into())
            })?;
        if aggregate_file_bytes > limits.max_file_bytes {
            return Err(InferenceError::ModelTooLarge {
                limit: limits.max_file_bytes,
                actual: aggregate_file_bytes,
            });
        }

        let remaining_elements = limits
            .max_tensor_elements
            .checked_sub(aggregate_elements)
            .filter(|remaining| *remaining > 0)
            .ok_or_else(|| {
                InferenceError::InvalidModel(
                    "aggregate checkpoint tensor element limit is exhausted".into(),
                )
            })?;
        let remaining_tensors = limits
            .max_tensor_count
            .checked_sub(aggregate_tensor_count)
            .filter(|remaining| *remaining > 0)
            .ok_or_else(|| {
                InferenceError::InvalidModel(
                    "aggregate checkpoint tensor count limit is exhausted".into(),
                )
            })?;
        let remaining_limits = ModelLoadLimits {
            max_file_bytes: limits.max_file_bytes - (aggregate_file_bytes - shard_size),
            max_tensor_elements: remaining_elements,
            max_tensor_count: remaining_tensors,
        };
        let shard_model = load_single_safetensors_model(&shard_path, remaining_limits)?;
        if shard_model.config.tie_word_embeddings {
            return Err(InferenceError::InvalidModel(
                "tied embedding aliases are not yet supported for sharded checkpoints".into(),
            ));
        }

        let mut actual_names = BTreeSet::new();
        for name in shard_model.tensors.keys() {
            actual_names.insert(name.clone());
        }
        let expected_canonical: BTreeSet<String> = expected_names
            .iter()
            .filter_map(|name| {
                if name.contains(".rotary_emb.") {
                    None
                } else if shard_model.config.tokenizer_id == "hf-tokenizer-json" {
                    map_hugging_face_tensor_name(name)
                } else {
                    Some(map_hugging_face_tensor_name(name).unwrap_or_else(|| name.clone()))
                }
            })
            .collect();
        if expected_canonical != actual_names {
            return Err(InferenceError::InvalidModel(format!(
                "Safetensors index weight_map does not match tensors stored in shard {:?}",
                shard_path
            )));
        }

        aggregate_tensor_count = aggregate_tensor_count
            .checked_add(shard_model.tensors.len())
            .ok_or_else(|| {
                InferenceError::InvalidModel("aggregate checkpoint tensor count overflow".into())
            })?;
        if aggregate_tensor_count > limits.max_tensor_count {
            return Err(InferenceError::InvalidModel(format!(
                "aggregate checkpoint tensor count exceeds configured limit {}",
                limits.max_tensor_count
            )));
        }
        let shard_elements = shard_model
            .tensors
            .values()
            .try_fold(0usize, |sum, tensor| sum.checked_add(tensor.len()))
            .ok_or_else(|| {
                InferenceError::InvalidModel("aggregate checkpoint tensor elements overflow".into())
            })?;
        aggregate_elements = aggregate_elements
            .checked_add(shard_elements)
            .ok_or_else(|| {
                InferenceError::InvalidModel("aggregate checkpoint tensor elements overflow".into())
            })?;
        if aggregate_elements > limits.max_tensor_elements {
            return Err(InferenceError::InvalidModel(format!(
                "aggregate checkpoint tensor elements {aggregate_elements} exceed limit {}",
                limits.max_tensor_elements
            )));
        }

        if let Some(model) = merged.as_mut() {
            let same_config = model.config.architecture == shard_model.config.architecture
                && model.config.tokenizer_id == shard_model.config.tokenizer_id
                && model.config.vocab_size == shard_model.config.vocab_size
                && model.config.hidden_size == shard_model.config.hidden_size
                && model.config.intermediate_size == shard_model.config.intermediate_size
                && model.config.num_heads == shard_model.config.num_heads
                && model.config.num_key_value_heads == shard_model.config.num_key_value_heads
                && model.config.num_layers == shard_model.config.num_layers
                && model.config.max_sequence_length == shard_model.config.max_sequence_length
                && model.config.rope_theta == shard_model.config.rope_theta
                && model.config.rms_norm_eps == shard_model.config.rms_norm_eps
                && model.config.eos_token_id == shard_model.config.eos_token_id
                && model.config.tie_word_embeddings == shard_model.config.tie_word_embeddings;
            if !same_config {
                return Err(InferenceError::InvalidModel(
                    "Safetensors shards disagree on model configuration".into(),
                ));
            }
            for (name, tensor) in shard_model.tensors {
                if model.tensors.insert(name.clone(), tensor).is_some() {
                    return Err(InferenceError::InvalidModel(format!(
                        "tensor {name} occurs in more than one Safetensors shard"
                    )));
                }
            }
            model.tensor_shapes.extend(shard_model.tensor_shapes);
        } else {
            merged = Some(shard_model);
        }
    }

    let model = merged.ok_or_else(|| {
        InferenceError::InvalidModel("Safetensors index references no shard files".into())
    })?;
    if model.tensors.is_empty() {
        return Err(InferenceError::InvalidModel(
            "sharded Safetensors checkpoint contains no loadable tensors".into(),
        ));
    }
    if model.tensors.len() != aggregate_tensor_count {
        return Err(InferenceError::InvalidModel(
            "merged Safetensors tensor count is inconsistent".into(),
        ));
    }
    Ok(model)
}

/// Compatibility name retained for the local runtime while the on-disk format
/// is the standard Safetensors container.
pub fn load_omni_model(
    path: &Path,
    limits: ModelLoadLimits,
) -> Result<LoadedModel, InferenceError> {
    load_safetensors_model(path, limits)
}

fn dtype_width(dtype: &str) -> Result<usize, InferenceError> {
    match dtype {
        "F32" => Ok(4),
        "F16" | "BF16" => Ok(2),
        other => Err(InferenceError::InvalidModel(format!(
            "unsupported Safetensors dtype {other}; supported: F32, F16, BF16"
        ))),
    }
}

fn read_tensor_f32(
    reader: &mut FileModelReader,
    absolute_offset: u64,
    descriptor: &TensorMetadata,
) -> Result<Vec<f32>, InferenceError> {
    let elements = descriptor
        .shape
        .iter()
        .try_fold(1usize, |count, dimension| count.checked_mul(*dimension))
        .ok_or_else(|| InferenceError::InvalidModel("tensor dimensions overflow".into()))?;
    let width = dtype_width(&descriptor.dtype)?;
    let total_bytes = elements
        .checked_mul(width)
        .ok_or_else(|| InferenceError::InvalidModel("tensor byte length overflow".into()))?;
    let chunk_limit = TENSOR_READ_CHUNK_BYTES / width * width;
    let mut values = Vec::with_capacity(elements);
    let mut consumed = 0usize;
    while consumed < total_bytes {
        let take = (total_bytes - consumed).min(chunk_limit);
        let offset = absolute_offset
            .checked_add(consumed as u64)
            .ok_or_else(|| InferenceError::InvalidModel("tensor chunk offset overflow".into()))?;
        let bytes = reader.read_range(offset, take)?;
        match descriptor.dtype.as_str() {
            "F32" => {
                for chunk in bytes.chunks_exact(4) {
                    values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
            }
            "F16" => {
                for chunk in bytes.chunks_exact(2) {
                    values.push(f16_to_f32(u16::from_le_bytes([chunk[0], chunk[1]])));
                }
            }
            "BF16" => {
                for chunk in bytes.chunks_exact(2) {
                    let bits = u32::from(u16::from_le_bytes([chunk[0], chunk[1]])) << 16;
                    values.push(f32::from_bits(bits));
                }
            }
            _ => {
                return Err(InferenceError::InvalidModel(
                    "unsupported tensor dtype".into(),
                ))
            }
        }
        consumed += take;
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(InferenceError::InvalidModel(
            "tensor contains non-finite values".into(),
        ));
    }
    Ok(values)
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let fraction = u32::from(bits & 0x03ff);
    let result = match exponent {
        0 if fraction == 0 => sign,
        0 => {
            let mut mantissa = fraction;
            let mut shift = 0_u32;
            while mantissa & 0x0400 == 0 {
                mantissa <<= 1;
                shift += 1;
            }
            let normalized = mantissa & 0x03ff;
            sign | ((127 - 15 - shift + 1) << 23) | (normalized << 13)
        }
        0x1f => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(result)
}

fn validate_config(config: &ModelConfig) -> Result<(), InferenceError> {
    if !matches!(config.architecture.as_str(), "omni_transformer" | "llama") {
        return Err(InferenceError::InvalidModel(format!(
            "unsupported architecture: {}",
            config.architecture
        )));
    }
    if config.tokenizer_id.trim().is_empty() {
        return Err(InferenceError::InvalidModel(
            "tokenizer_id must not be empty".into(),
        ));
    }
    if config.vocab_size < 2
        || config.hidden_size == 0
        || config.intermediate_size == 0
        || config.num_heads == 0
        || config.num_layers == 0
        || config.max_sequence_length == 0
    {
        return Err(InferenceError::InvalidModel(
            "model dimensions must be non-zero and vocabulary >= 2".into(),
        ));
    }
    if config.vocab_size > 1_000_000
        || config.hidden_size > 65_536
        || config.intermediate_size > 262_144
        || config.num_layers > 256
        || config.max_sequence_length > 1_000_000
    {
        return Err(InferenceError::InvalidModel(
            "model dimensions exceed hard safety limits".into(),
        ));
    }
    let kv_heads = if config.num_key_value_heads == 0 {
        config.num_heads
    } else {
        config.num_key_value_heads
    };
    if config.hidden_size % config.num_heads != 0
        || (config.hidden_size / config.num_heads) % 2 != 0
        || kv_heads == 0
        || kv_heads > config.num_heads
        || config.num_heads % kv_heads != 0
    {
        return Err(InferenceError::InvalidModel(
            "hidden size must divide evenly into heads with even head dimensions".into(),
        ));
    }
    if !config.rms_norm_eps.is_finite() || config.rms_norm_eps <= 0.0 {
        return Err(InferenceError::InvalidModel(
            "rms_norm_eps must be finite and positive".into(),
        ));
    }
    if !config.rope_theta.is_finite() || config.rope_theta <= 1.0 {
        return Err(InferenceError::InvalidModel(
            "rope_theta must be finite and greater than one".into(),
        ));
    }
    if config
        .eos_token_id
        .is_some_and(|id| id as usize >= config.vocab_size)
    {
        return Err(InferenceError::InvalidModel(
            "EOS token ID is outside vocabulary".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod hugging_face_mapping_tests {
    use super::*;

    #[test]
    fn maps_standard_llama_transformers_parameter_names() {
        assert_eq!(
            map_hugging_face_tensor_name("model.embed_tokens.weight").as_deref(),
            Some("tok_embeddings.weight")
        );
        assert_eq!(
            map_hugging_face_tensor_name("model.layers.3.self_attn.q_proj.weight").as_deref(),
            Some("layers.3.attention.wq.weight")
        );
        assert_eq!(
            map_hugging_face_tensor_name("model.layers.3.mlp.down_proj.weight").as_deref(),
            Some("layers.3.feed_forward.w2.weight")
        );
        assert_eq!(
            map_hugging_face_tensor_name("lm_head.weight").as_deref(),
            Some("output.weight")
        );
        assert_eq!(
            map_hugging_face_tensor_name("model.layers.0.self_attn.rotary_emb.inv_freq"),
            None
        );
        assert_eq!(
            map_hugging_face_tensor_name("model.layers.0.self_attn.q_proj.bias"),
            None
        );
    }
}

#[cfg(test)]
mod grouped_query_config_tests {
    use super::*;

    fn config(kv_heads: usize) -> ModelConfig {
        ModelConfig {
            architecture: "llama".into(),
            tokenizer_id: "byte".into(),
            vocab_size: 16,
            hidden_size: 16,
            intermediate_size: 32,
            num_heads: 4,
            num_key_value_heads: kv_heads,
            num_layers: 2,
            max_sequence_length: 32,
            rope_theta: 10_000.0,
            rms_norm_eps: 1.0e-5,
            eos_token_id: None,
            tie_word_embeddings: false,
        }
    }

    #[test]
    fn accepts_multi_query_and_grouped_query_head_layouts() {
        assert!(validate_config(&config(1)).is_ok());
        assert!(validate_config(&config(2)).is_ok());
        assert!(validate_config(&config(4)).is_ok());
    }

    #[test]
    fn rejects_invalid_key_value_head_counts() {
        assert!(validate_config(&config(0)).is_err());
        assert!(validate_config(&config(3)).is_err());
        assert!(validate_config(&config(5)).is_err());
    }

    #[test]
    fn legacy_model_config_defaults_to_multi_head_attention() {
        let json = serde_json::json!({
            "architecture": "llama",
            "vocab_size": 16,
            "hidden_size": 16,
            "intermediate_size": 32,
            "num_heads": 4,
            "num_layers": 2,
            "max_sequence_length": 32
        });
        let parsed: ModelConfig = serde_json::from_value(json).expect("legacy config parses");
        assert_eq!(parsed.num_key_value_heads, 0);
        assert!(validate_config(&parsed).is_ok());
    }
}


#[cfg(test)]
mod sharded_safetensors_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "omniroute-sharded-safetensors-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_shard(path: &Path, tensor_name: &str, value: f32) {
        let config = serde_json::json!({
            "architecture": "omni_transformer",
            "tokenizer_id": "byte",
            "vocab_size": 2,
            "hidden_size": 2,
            "intermediate_size": 2,
            "num_heads": 1,
            "num_layers": 1,
            "max_sequence_length": 8
        });
        let mut header = serde_json::Map::new();
        header.insert(
            "__metadata__".into(),
            serde_json::json!({ "omni.config": config.to_string() }),
        );
        header.insert(
            tensor_name.into(),
            serde_json::json!({
                "dtype": "F32",
                "shape": [1],
                "data_offsets": [0, 4]
            }),
        );
        let mut bytes = serde_json::to_vec(&header).expect("serialize header");
        while bytes.len() % 8 != 0 {
            bytes.push(b' ');
        }
        let mut file = std::fs::File::create(path).expect("create shard");
        use std::io::Write;
        file.write_all(&(bytes.len() as u64).to_le_bytes())
            .expect("write header length");
        file.write_all(&bytes).expect("write header");
        file.write_all(&value.to_le_bytes()).expect("write tensor");
    }

    #[test]
    fn merges_tensors_from_multiple_indexed_shards() {
        let directory = TestDirectory::new();
        write_shard(
            &directory.path().join("model-00001-of-00002.safetensors"),
            "alpha",
            1.25,
        );
        write_shard(
            &directory.path().join("model-00002-of-00002.safetensors"),
            "beta",
            -2.5,
        );
        let index = serde_json::json!({
            "metadata": { "total_size": 8 },
            "weight_map": {
                "alpha": "model-00001-of-00002.safetensors",
                "beta": "model-00002-of-00002.safetensors"
            }
        });
        std::fs::write(
            directory.path().join("model.safetensors.index.json"),
            serde_json::to_vec(&index).expect("serialize index"),
        )
        .expect("write index");

        let loaded = load_safetensors_model(
            &directory.path().join("model.safetensors.index.json"),
            ModelLoadLimits::default(),
        )
        .expect("load sharded checkpoint");
        assert_eq!(loaded.tensors.get("alpha").expect("alpha tensor"), &[1.25]);
        assert_eq!(loaded.tensors.get("beta").expect("beta tensor"), &[-2.5]);
        assert_eq!(loaded.tensors.len(), 2);
    }

    #[test]
    fn rejects_shard_path_traversal_before_opening_a_shard() {
        let directory = TestDirectory::new();
        let index = serde_json::json!({
            "weight_map": { "tensor": "../outside.safetensors" }
        });
        let index_path = directory.path().join("model.safetensors.index.json");
        std::fs::write(
            &index_path,
            serde_json::to_vec(&index).expect("serialize index"),
        )
        .expect("write index");

        let error = load_safetensors_model(&index_path, ModelLoadLimits::default())
            .expect_err("traversal must be rejected");
        assert!(error.to_string().contains("safe relative path"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_shard_that_escapes_checkpoint_directory() {
        use std::os::unix::fs::symlink;

        let directory = TestDirectory::new();
        let outside = TestDirectory::new();
        write_shard(&outside.path().join("outside.safetensors"), "tensor", 1.0);
        symlink(
            outside.path().join("outside.safetensors"),
            directory.path().join("linked.safetensors"),
        )
        .expect("create shard symlink");
        let index = serde_json::json!({
            "weight_map": { "tensor": "linked.safetensors" }
        });
        let index_path = directory.path().join("model.safetensors.index.json");
        std::fs::write(&index_path, serde_json::to_vec(&index).expect("serialize index"))
            .expect("write index");

        let error = load_safetensors_model(&index_path, ModelLoadLimits::default())
            .expect_err("symlink escape must be rejected");
        assert!(error.to_string().contains("resolves outside"));
    }

    #[test]
    fn rejects_aggregate_tensor_elements_across_shards() {
        let directory = TestDirectory::new();
        write_shard(&directory.path().join("first.safetensors"), "alpha", 1.0);
        write_shard(&directory.path().join("second.safetensors"), "beta", 2.0);
        let index = serde_json::json!({
            "weight_map": {
                "alpha": "first.safetensors",
                "beta": "second.safetensors"
            }
        });
        let index_path = directory.path().join("model.safetensors.index.json");
        std::fs::write(&index_path, serde_json::to_vec(&index).expect("serialize index"))
            .expect("write index");
        let limits = ModelLoadLimits {
            max_tensor_elements: 1,
            ..ModelLoadLimits::default()
        };

        let error = load_safetensors_model(&index_path, limits)
            .expect_err("aggregate element budget must be enforced");
        assert!(error.to_string().contains("tensor element limit"));
    }

    #[test]
    fn rejects_index_that_exceeds_tensor_count_budget() {
        let directory = TestDirectory::new();
        let index = serde_json::json!({
            "weight_map": {
                "first": "one.safetensors",
                "second": "two.safetensors"
            }
        });
        let index_path = directory.path().join("model.safetensors.index.json");
        std::fs::write(&index_path, serde_json::to_vec(&index).expect("serialize index"))
            .expect("write index");
        let limits = ModelLoadLimits {
            max_tensor_count: 1,
            ..ModelLoadLimits::default()
        };

        let error = load_safetensors_model(&index_path, limits)
            .expect_err("index tensor count must be bounded");
        assert!(error.to_string().contains("tensor count"));
    }
}
