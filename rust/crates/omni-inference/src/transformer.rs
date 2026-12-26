use crate::model_format::{LoadedModel, ModelConfig};
use crate::{ExecutionBackend, InferenceError, TokenDecoder};
use omni_memory::KvCache;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

#[derive(Debug)]
struct LayerWeights {
    attention_norm: Vec<f32>,
    wq: Vec<f32>,
    wk: Vec<f32>,
    wv: Vec<f32>,
    wo: Vec<f32>,
    ffn_norm: Vec<f32>,
    w1: Vec<f32>,
    w2: Vec<f32>,
    w3: Vec<f32>,
}

/// CPU reference decoder for Llama-style pre-norm decoder-only transformers.
/// Weight layout is row-major [output_features, input_features]. Attention is
/// multi-head, causal and uses RoPE; the KV cache is bounded by model context.
const MAX_ACTIVE_SESSIONS: usize = 8;

struct SessionState {
    tokens: Vec<u32>,
    logits: Vec<f32>,
}

pub struct TransformerDecoder {
    config: ModelConfig,
    embeddings: Vec<f32>,
    layers: Vec<LayerWeights>,
    final_norm: Vec<f32>,
    output: Vec<f32>,
    kv: Mutex<KvCache>,
    sessions: Mutex<HashMap<u64, SessionState>>,
    backend: Box<dyn ExecutionBackend>,
}

impl std::fmt::Debug for TransformerDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransformerDecoder")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl TransformerDecoder {
    pub fn from_model(model: LoadedModel, kv_cache_bytes: usize) -> Result<Self, InferenceError> {
        Self::from_model_with_backend(model, kv_cache_bytes, Box::new(crate::CpuBackend))
    }

    pub fn from_model_with_backend(
        mut model: LoadedModel,
        kv_cache_bytes: usize,
        backend: Box<dyn ExecutionBackend>,
    ) -> Result<Self, InferenceError> {
        let config = model.config;
        let mut tensor_shapes = model.tensor_shapes;
        let h = config.hidden_size;
        let i = config.intermediate_size;
        let kv_heads = if config.num_key_value_heads == 0 {
            config.num_heads
        } else {
            config.num_key_value_heads
        };
        let kv_hidden = kv_heads.checked_mul(h / config.num_heads).ok_or_else(|| {
            InferenceError::InvalidModel("key/value projection dimensions overflow".into())
        })?;
        let v = config.vocab_size;
        let _vocab_hidden = v.checked_mul(h).ok_or_else(|| {
            InferenceError::InvalidModel("vocabulary embedding dimensions overflow".into())
        })?;
        let _hidden_hidden = h
            .checked_mul(h)
            .ok_or_else(|| InferenceError::InvalidModel("attention dimensions overflow".into()))?;
        let _intermediate_hidden = i.checked_mul(h).ok_or_else(|| {
            InferenceError::InvalidModel("feed-forward dimensions overflow".into())
        })?;
        let expected = [
            ("tok_embeddings.weight", vec![v, h]),
            ("norm.weight", vec![h]),
            ("output.weight", vec![v, h]),
        ];
        for (name, shape) in expected {
            validate_tensor(&model.tensors, &tensor_shapes, name, &shape)?;
        }
        let embeddings = take_tensor(
            &mut model.tensors,
            &mut tensor_shapes,
            "tok_embeddings.weight",
            &[v, h],
        )?;
        let final_norm = take_tensor(&mut model.tensors, &mut tensor_shapes, "norm.weight", &[h])?;
        let output = take_tensor(
            &mut model.tensors,
            &mut tensor_shapes,
            "output.weight",
            &[v, h],
        )?;
        let mut layers = Vec::with_capacity(config.num_layers);
        for layer in 0..config.num_layers {
            let prefix = format!("layers.{layer}.");
            layers.push(LayerWeights {
                attention_norm: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention_norm.weight"),
                    &[h],
                )?,
                wq: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention.wq.weight"),
                    &[h, h],
                )?,
                wk: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention.wk.weight"),
                    &[kv_hidden, h],
                )?,
                wv: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention.wv.weight"),
                    &[kv_hidden, h],
                )?,
                wo: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention.wo.weight"),
                    &[h, h],
                )?,
                ffn_norm: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}ffn_norm.weight"),
                    &[h],
                )?,
                w1: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}feed_forward.w1.weight"),
                    &[i, h],
                )?,
                w2: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}feed_forward.w2.weight"),
                    &[h, i],
                )?,
                w3: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}feed_forward.w3.weight"),
                    &[i, h],
                )?,
            });
        }
        if !model.tensors.is_empty() || !tensor_shapes.is_empty() {
            return Err(InferenceError::InvalidModel(format!(
                "unrecognized tensors: {}",
                model.tensors.keys().cloned().collect::<Vec<_>>().join(", ")
            )));
        }
        let cache_bytes = kv_cache_bytes.max(1);
        Ok(Self {
            config,
            embeddings,
            layers,
            final_norm,
            output,
            kv: Mutex::new(KvCache::new(cache_bytes)),
            sessions: Mutex::new(HashMap::new()),
            backend,
        })
    }

    pub fn config(&self) -> &ModelConfig {
        &self.config
    }

    fn project(
        &self,
        weights: &[f32],
        outputs: usize,
        inputs: usize,
        vector: &[f32],
    ) -> Result<Vec<f32>, InferenceError> {
        self.backend.linear_f32(vector, weights, outputs, inputs)
    }

    fn forward_context(
        &self,
        generation_id: u64,
        context: &[u32],
    ) -> Result<Vec<f32>, InferenceError> {
        if context.is_empty() || context.len() > self.config.max_sequence_length {
            return Err(InferenceError::InvalidModel(format!(
                "context length must be in 1..={}",
                self.config.max_sequence_length
            )));
        }
        if context
            .iter()
            .any(|token| *token as usize >= self.config.vocab_size)
        {
            return Err(InferenceError::InvalidModel(
                "input token ID is outside model vocabulary".into(),
            ));
        }

        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| InferenceError::InvalidModel("decoder session lock poisoned".into()))?;
        let start_position = match sessions.get(&generation_id) {
            Some(state)
                if context.len() >= state.tokens.len()
                    && context[..state.tokens.len()] == state.tokens[..] =>
            {
                if context.len() == state.tokens.len() {
                    return Ok(state.logits.clone());
                }
                state.tokens.len()
            }
            Some(_) => {
                self.remove_cached_sequence(generation_id)?;
                sessions.remove(&generation_id);
                0
            }
            None => {
                if sessions.len() >= MAX_ACTIVE_SESSIONS {
                    return Err(InferenceError::InvalidModel(
                        "decoder session capacity exhausted".into(),
                    ));
                }
                0
            }
        };

        let mut logits = sessions
            .get(&generation_id)
            .map(|state| state.logits.clone())
            .unwrap_or_default();
        let result = (|| -> Result<Vec<f32>, InferenceError> {
            let h = self.config.hidden_size;
            let heads = self.config.num_heads;
            let kv_heads = if self.config.num_key_value_heads == 0 {
                heads
            } else {
                self.config.num_key_value_heads
            };
            let head_dim = h / heads;
            let kv_hidden = kv_heads * head_dim;
            let query_groups = heads / kv_heads;

            for (position, token_id) in context.iter().copied().enumerate().skip(start_position) {
                let token = token_id as usize;
                let embedding_start = token * h;
                let mut hidden = self.embeddings[embedding_start..embedding_start + h].to_vec();

                for (layer_index, layer) in self.layers.iter().enumerate() {
                    let layer_sequence = cache_sequence(generation_id, layer_index);
                    let normalized =
                        rms_norm(&hidden, &layer.attention_norm, self.config.rms_norm_eps)?;
                    let mut query = self.project(&layer.wq, h, h, &normalized)?;
                    let mut key = self.project(&layer.wk, kv_hidden, h, &normalized)?;
                    let value = self.project(&layer.wv, kv_hidden, h, &normalized)?;
                    apply_rope(
                        &mut query,
                        position,
                        heads,
                        head_dim,
                        self.config.rope_theta,
                    );
                    apply_rope(
                        &mut key,
                        position,
                        kv_heads,
                        head_dim,
                        self.config.rope_theta,
                    );
                    let position_id = u32::try_from(position)
                        .map_err(|_| InferenceError::InvalidModel("position exceeds u32".into()))?;
                    self.kv
                        .lock()
                        .map_err(|_| InferenceError::InvalidModel("KV cache lock poisoned".into()))?
                        .insert(layer_sequence, position_id, key, value)
                        .map_err(|error| {
                            InferenceError::InvalidModel(format!("KV cache insert failed: {error}"))
                        })?;

                    let mut attended = vec![0.0_f32; h];
                    let mut cache = self.kv.lock().map_err(|_| {
                        InferenceError::InvalidModel("KV cache lock poisoned".into())
                    })?;
                    for head in 0..heads {
                        let head_start = head * head_dim;
                        let q = &query[head_start..head_start + head_dim];
                        let mut scores = Vec::with_capacity(position + 1);
                        let mut values = Vec::with_capacity(position + 1);
                        for past in 0..=position {
                            let past_id = u32::try_from(past).map_err(|_| {
                                InferenceError::InvalidModel("position exceeds u32".into())
                            })?;
                            let entry = cache.get(layer_sequence, past_id).ok_or_else(|| {
                                InferenceError::InvalidModel("KV cache entry disappeared".into())
                            })?;
                            if entry.key.len() != kv_hidden || entry.value.len() != kv_hidden {
                                return Err(InferenceError::InvalidModel(
                                    "KV cache entry has invalid dimensions".into(),
                                ));
                            }
                            let kv_head_start = (head / query_groups) * head_dim;
                            let key_slice = &entry.key[kv_head_start..kv_head_start + head_dim];
                            let value_slice = &entry.value[kv_head_start..kv_head_start + head_dim];
                            scores.push(dot(q, key_slice) / (head_dim as f32).sqrt());
                            values.push(value_slice.to_vec());
                        }
                        softmax_in_place(&mut scores)?;
                        for (score, value_slice) in scores.iter().zip(values.iter()) {
                            for (target, component) in attended[head_start..head_start + head_dim]
                                .iter_mut()
                                .zip(value_slice.iter())
                            {
                                *target += score * component;
                            }
                        }
                    }
                    drop(cache);

                    let attention_output = self.project(&layer.wo, h, h, &attended)?;
                    add_in_place(&mut hidden, &attention_output)?;
                    let normalized = rms_norm(&hidden, &layer.ffn_norm, self.config.rms_norm_eps)?;
                    let gate =
                        self.project(&layer.w1, self.config.intermediate_size, h, &normalized)?;
                    let up =
                        self.project(&layer.w3, self.config.intermediate_size, h, &normalized)?;
                    let mut gated = Vec::with_capacity(self.config.intermediate_size);
                    for (gate_value, up_value) in gate.iter().zip(up.iter()) {
                        let silu = *gate_value / (1.0 + (-*gate_value).exp());
                        gated.push(silu * up_value);
                    }
                    let down = self.project(&layer.w2, h, self.config.intermediate_size, &gated)?;
                    add_in_place(&mut hidden, &down)?;
                }

                let normalized = rms_norm(&hidden, &self.final_norm, self.config.rms_norm_eps)?;
                logits = self.project(&self.output, self.config.vocab_size, h, &normalized)?;
            }
            Ok(logits)
        })();

        match result {
            Ok(logits) => {
                sessions.insert(
                    generation_id,
                    SessionState {
                        tokens: context.to_vec(),
                        logits: logits.clone(),
                    },
                );
                Ok(logits)
            }
            Err(error) => {
                self.remove_cached_sequence(generation_id)?;
                sessions.remove(&generation_id);
                Err(error)
            }
        }
    }

    fn remove_cached_sequence(&self, generation_id: u64) -> Result<(), InferenceError> {
        let mut cache = self
            .kv
            .lock()
            .map_err(|_| InferenceError::InvalidModel("KV cache lock poisoned".into()))?;
        for layer_index in 0..self.layers.len() {
            cache.remove_sequence(cache_sequence(generation_id, layer_index));
        }
        Ok(())
    }
}

impl TokenDecoder for TransformerDecoder {
    fn next_token_logits(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError> {
        self.forward_context(0, context)
    }

    fn next_token_logits_for(
        &self,
        generation_id: u64,
        context: &[u32],
    ) -> Result<Vec<f32>, InferenceError> {
        self.forward_context(generation_id, context)
    }

    fn end_sequence(&self, generation_id: u64) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(&generation_id);
        }
        let _ = self.remove_cached_sequence(generation_id);
    }
}

fn cache_sequence(generation_id: u64, layer_index: usize) -> u64 {
    generation_id
        .wrapping_mul(0x9e3779b97f4a7c15)
        .wrapping_add(layer_index as u64 + 1)
        .max(1)
}

fn validate_tensor(
    tensors: &BTreeMap<String, Vec<f32>>,
    shapes: &BTreeMap<String, Vec<usize>>,
    name: &str,
    expected_shape: &[usize],
) -> Result<(), InferenceError> {
    let actual_shape = shapes
        .get(name)
        .ok_or_else(|| InferenceError::InvalidModel(format!("missing tensor shape {name}")))?;
    if actual_shape != expected_shape {
        return Err(InferenceError::InvalidModel(format!(
            "tensor {name} shape mismatch: expected {expected_shape:?}, got {actual_shape:?}"
        )));
    }
    let expected = expected_shape
        .iter()
        .try_fold(1usize, |count, dimension| count.checked_mul(*dimension))
        .ok_or_else(|| {
            InferenceError::InvalidModel(format!("expected tensor shape {name} overflows"))
        })?;
    match tensors.get(name) {
        Some(values) if values.len() == expected => Ok(()),
        Some(values) => Err(InferenceError::ShapeMismatch {
            expected,
            actual: values.len(),
        }),
        None => Err(InferenceError::InvalidModel(format!(
            "missing tensor {name}"
        ))),
    }
}

fn take_tensor(
    tensors: &mut BTreeMap<String, Vec<f32>>,
    shapes: &mut BTreeMap<String, Vec<usize>>,
    name: &str,
    expected_shape: &[usize],
) -> Result<Vec<f32>, InferenceError> {
    validate_tensor(tensors, shapes, name, expected_shape)?;
    shapes.remove(name);
    tensors
        .remove(name)
        .ok_or_else(|| InferenceError::InvalidModel(format!("missing tensor {name}")))
}

fn dot(lhs: &[f32], rhs: &[f32]) -> f32 {
    lhs.iter().zip(rhs.iter()).map(|(a, b)| a * b).sum()
}

fn rms_norm(input: &[f32], weights: &[f32], epsilon: f32) -> Result<Vec<f32>, InferenceError> {
    if input.len() != weights.len() || input.is_empty() {
        return Err(InferenceError::InvalidModel(
            "RMSNorm shape mismatch".into(),
        ));
    }
    let mean_square = input.iter().map(|value| value * value).sum::<f32>() / input.len() as f32;
    let inverse = (mean_square + epsilon).sqrt().recip();
    let output: Vec<f32> = input
        .iter()
        .zip(weights.iter())
        .map(|(value, weight)| value * inverse * weight)
        .collect();
    if output.iter().any(|value| !value.is_finite()) {
        return Err(InferenceError::InvalidModel(
            "RMSNorm produced non-finite values".into(),
        ));
    }
    Ok(output)
}

fn add_in_place(target: &mut [f32], rhs: &[f32]) -> Result<(), InferenceError> {
    if target.len() != rhs.len() {
        return Err(InferenceError::InvalidModel(
            "residual shape mismatch".into(),
        ));
    }
    for (left, right) in target.iter_mut().zip(rhs.iter()) {
        *left += right;
        if !left.is_finite() {
            return Err(InferenceError::InvalidModel(
                "residual addition overflow".into(),
            ));
        }
    }
    Ok(())
}

fn apply_rope(vector: &mut [f32], position: usize, heads: usize, head_dim: usize, theta: f32) {
    for head in 0..heads {
        let base = head * head_dim;
        for pair in 0..(head_dim / 2) {
            let exponent = (2 * pair) as f32 / head_dim as f32;
            let angle = position as f32 / theta.powf(exponent);
            let (sin, cos) = angle.sin_cos();
            let left = base + pair * 2;
            let right = left + 1;
            let x = vector[left];
            let y = vector[right];
            vector[left] = x * cos - y * sin;
            vector[right] = x * sin + y * cos;
        }
    }
}

fn softmax_in_place(values: &mut [f32]) -> Result<(), InferenceError> {
    let maximum = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if !maximum.is_finite() {
        return Err(InferenceError::InvalidModel(
            "attention scores are non-finite".into(),
        ));
    }
    let mut sum = 0.0_f32;
    for value in values.iter_mut() {
        *value = (*value - maximum).exp();
        sum += *value;
    }
    if !sum.is_finite() || sum <= 0.0 {
        return Err(InferenceError::InvalidModel(
            "attention softmax normalization failed".into(),
        ));
    }
    for value in values {
        *value /= sum;
    }
    Ok(())
}

#[cfg(test)]
mod grouped_query_attention_tests {
    use super::*;
    use crate::ModelConfig;

    fn tensor(
        tensors: &mut BTreeMap<String, Vec<f32>>,
        shapes: &mut BTreeMap<String, Vec<usize>>,
        name: &str,
        shape: Vec<usize>,
        seed: usize,
    ) {
        let count = shape.iter().product();
        let values = (0..count)
            .map(|index| (((index + seed) as f32) * 0.173).sin() * 0.2)
            .collect();
        tensors.insert(name.to_string(), values);
        shapes.insert(name.to_string(), shape);
    }

    fn tiny_gqa_model() -> LoadedModel {
        let mut tensors = BTreeMap::new();
        let mut tensor_shapes = BTreeMap::new();
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "tok_embeddings.weight", vec![8, 4], 1,
        );
        tensor(&mut tensors, &mut tensor_shapes, "norm.weight", vec![4], 2);
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "output.weight", vec![8, 4], 3,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.attention_norm.weight", vec![4], 4,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.attention.wq.weight", vec![4, 4], 5,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.attention.wk.weight", vec![2, 4], 6,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.attention.wv.weight", vec![2, 4], 7,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.attention.wo.weight", vec![4, 4], 8,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.ffn_norm.weight", vec![4], 9,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.feed_forward.w1.weight", vec![8, 4], 10,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.feed_forward.w2.weight", vec![4, 8], 11,
        );
        tensor(
            &mut tensors,
            &mut tensor_shapes,
            "layers.0.feed_forward.w3.weight", vec![8, 4], 12,
        );
        LoadedModel {
            config: ModelConfig {
                architecture: "llama".into(),
                tokenizer_id: "byte".into(),
                vocab_size: 8,
                hidden_size: 4,
                intermediate_size: 8,
                num_heads: 2,
                num_key_value_heads: 1,
                num_layers: 1,
                max_sequence_length: 16,
                rope_theta: 10_000.0,
                rms_norm_eps: 1.0e-5,
                eos_token_id: None,
                tie_word_embeddings: false,
            },
            tensors,
            tensor_shapes,
        }
    }

    #[test]
    fn grouped_query_attention_uses_shared_kv_head_and_incremental_cache() {
        let decoder = TransformerDecoder::from_model(tiny_gqa_model(), 4096)
            .expect("valid GQA model should load");
        let incremental_first = decoder
            .next_token_logits_for(71, &[1])
            .expect("first GQA token should run");
        assert_eq!(incremental_first.len(), 8);
        let incremental_second = decoder
            .next_token_logits_for(71, &[1, 2])
            .expect("second GQA token should reuse cached KV state");

        let fresh = TransformerDecoder::from_model(tiny_gqa_model(), 4096)
            .expect("fresh GQA model should load");
        let fresh_second = fresh
            .next_token_logits_for(72, &[1, 2])
            .expect("fresh two-token GQA context should run");
        assert_eq!(incremental_second.len(), fresh_second.len());
        for (cached, recomputed) in incremental_second.iter().zip(fresh_second.iter()) {
            assert!((cached - recomputed).abs() < 1.0e-6);
        }
    }
}
