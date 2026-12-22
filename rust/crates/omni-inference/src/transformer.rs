use crate::model_format::{LoadedModel, ModelConfig};
use crate::{ExecutionBackend, InferenceError, TokenDecoder};
use omni_memory::KvCache;
use std::collections::BTreeMap;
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
pub struct TransformerDecoder {
    config: ModelConfig,
    embeddings: Vec<f32>,
    layers: Vec<LayerWeights>,
    final_norm: Vec<f32>,
    output: Vec<f32>,
    kv: Mutex<KvCache>,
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
                    &[h, h],
                )?,
                wv: take_tensor(
                    &mut model.tensors,
                    &mut tensor_shapes,
                    &format!("{prefix}attention.wv.weight"),
                    &[h, h],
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

    fn forward_context(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError> {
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
        let h = self.config.hidden_size;
        let heads = self.config.num_heads;
        let head_dim = h / heads;
        let sequence = context.len();
        let sequence_id = context
            .iter()
            .fold(0xcbf29ce484222325_u64, |hash, token| {
                (hash ^ u64::from(*token)).wrapping_mul(0x100000001b3)
            })
            .max(1);

        let mut states = Vec::with_capacity(sequence);
        for token in context {
            let start = *token as usize * h;
            states.push(self.embeddings[start..start + h].to_vec());
        }

        for (layer_index, layer) in self.layers.iter().enumerate() {
            let layer_sequence =
                sequence_id ^ (layer_index as u64).wrapping_mul(0x9e3779b97f4a7c15);
            let mut queries = Vec::with_capacity(sequence);
            {
                let mut cache = self
                    .kv
                    .lock()
                    .map_err(|_| InferenceError::InvalidModel("KV cache lock poisoned".into()))?;
                cache.remove_sequence(layer_sequence);
                for (position, state) in states.iter().enumerate() {
                    let normalized = rms_norm(state, &layer.attention_norm)?;
                    let mut q = self.project(&layer.wq, h, h, &normalized)?;
                    let mut k = self.project(&layer.wk, h, h, &normalized)?;
                    let v = self.project(&layer.wv, h, h, &normalized)?;
                    apply_rope(&mut q, position, heads, head_dim, self.config.rope_theta);
                    apply_rope(&mut k, position, heads, head_dim, self.config.rope_theta);
                    let position_u32 = u32::try_from(position)
                        .map_err(|_| InferenceError::InvalidModel("position exceeds u32".into()))?;
                    cache
                        .insert(layer_sequence, position_u32, k, v)
                        .map_err(|error| {
                            InferenceError::InvalidModel(format!("KV cache insert failed: {error}"))
                        })?;
                    queries.push(q);
                }
            }

            let mut next_states = Vec::with_capacity(sequence);
            for (position, query) in queries.iter().enumerate() {
                let mut attended = vec![0.0_f32; h];
                let mut cache = self
                    .kv
                    .lock()
                    .map_err(|_| InferenceError::InvalidModel("KV cache lock poisoned".into()))?;
                for head in 0..heads {
                    let q_start = head * head_dim;
                    let q = &query[q_start..q_start + head_dim];
                    let mut scores = Vec::with_capacity(position + 1);
                    let mut values = Vec::with_capacity(position + 1);
                    for past in 0..=position {
                        let past_u32 = u32::try_from(past).map_err(|_| {
                            InferenceError::InvalidModel("position exceeds u32".into())
                        })?;
                        let entry = cache.get(layer_sequence, past_u32).ok_or_else(|| {
                            InferenceError::InvalidModel("KV cache entry disappeared".into())
                        })?;
                        let key = &entry.key[head * head_dim..(head + 1) * head_dim];
                        let value = &entry.value[head * head_dim..(head + 1) * head_dim];
                        let score = dot(q, key) / (head_dim as f32).sqrt();
                        scores.push(score);
                        values.push(value.to_vec());
                    }
                    softmax_in_place(&mut scores)?;
                    for (score, value) in scores.iter().zip(values.iter()) {
                        for index in 0..head_dim {
                            attended[q_start + index] += score * value[index];
                        }
                    }
                }
                drop(cache);
                let attention_output = self.project(&layer.wo, h, h, &attended)?;
                let mut residual = states[position].clone();
                add_in_place(&mut residual, &attention_output)?;
                let normalized = rms_norm(&residual, &layer.ffn_norm)?;
                let gate =
                    self.project(&layer.w1, self.config.intermediate_size, h, &normalized)?;
                let up = self.project(&layer.w3, self.config.intermediate_size, h, &normalized)?;
                let mut gated = Vec::with_capacity(self.config.intermediate_size);
                for (gate_value, up_value) in gate.iter().zip(up.iter()) {
                    let silu = *gate_value / (1.0 + (-*gate_value).exp());
                    gated.push(silu * up_value);
                }
                let down = self.project(&layer.w2, h, self.config.intermediate_size, &gated)?;
                add_in_place(&mut residual, &down)?;
                next_states.push(residual);
            }
            self.kv
                .lock()
                .map_err(|_| InferenceError::InvalidModel("KV cache lock poisoned".into()))?
                .remove_sequence(layer_sequence);
            states = next_states;
        }

        let mut last = states
            .pop()
            .ok_or_else(|| InferenceError::InvalidModel("decoder produced no states".into()))?;
        last = rms_norm(&last, &self.final_norm)?;
        self.project(&self.output, self.config.vocab_size, h, &last)
    }
}

impl TokenDecoder for TransformerDecoder {
    fn next_token_logits(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError> {
        self.forward_context(context)
    }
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

fn rms_norm(input: &[f32], weights: &[f32]) -> Result<Vec<f32>, InferenceError> {
    if input.len() != weights.len() || input.is_empty() {
        return Err(InferenceError::InvalidModel(
            "RMSNorm shape mismatch".into(),
        ));
    }
    let mean_square = input.iter().map(|value| value * value).sum::<f32>() / input.len() as f32;
    let inverse = (mean_square + 1.0e-5).sqrt().recip();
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
