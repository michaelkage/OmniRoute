//! Optional Candle-backed GPU execution with a bounded persistent weight cache.
//!
//! Dense projection weights are uploaded once per backend/cache key and retained
//! on-device across autoregressive tokens. Activations and results still cross
//! the host/device boundary for each projection; this is not a fully resident
//! transformer implementation.

use crate::{BackendCapabilities, BackendKind, ExecutionBackend, InferenceError, Tensor};
use candle_core::{Device, Tensor as CandleTensor};
use omni_quant::PackedTensor;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

const DEFAULT_WEIGHT_CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug)]
struct CachedWeight {
    tensor: Arc<CandleTensor>,
    // Retaining exact host bits makes hash collisions harmless.
    host_bits: Vec<u32>,
    output_features: usize,
    input_features: usize,
    accounted_bytes: usize,
}

#[derive(Debug, Default)]
struct WeightCache {
    entries: HashMap<u64, CachedWeight>,
    lru: VecDeque<u64>,
    used_bytes: usize,
    hits: u64,
    uploads: u64,
}

impl WeightCache {
    fn touch(&mut self, key: u64) {
        self.lru.retain(|candidate| *candidate != key);
        self.lru.push_back(key);
    }

    fn remove(&mut self, key: u64) {
        if let Some(entry) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(entry.accounted_bytes);
        }
        self.lru.retain(|candidate| *candidate != key);
    }

    fn insert(&mut self, key: u64, entry: CachedWeight, limit: usize) {
        self.remove(key);
        while self.used_bytes.saturating_add(entry.accounted_bytes) > limit {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            self.remove(oldest);
        }
        if entry.accounted_bytes <= limit {
            self.used_bytes = self.used_bytes.saturating_add(entry.accounted_bytes);
            self.entries.insert(key, entry);
            self.touch(key);
        }
    }
}

#[derive(Debug, Clone)]
pub struct CandleGpuBackend {
    kind: BackendKind,
    device: Arc<Device>,
    weight_cache: Arc<Mutex<WeightCache>>,
    weight_cache_limit: usize,
}

impl CandleGpuBackend {
    #[cfg(feature = "cuda")]
    pub fn cuda() -> Result<Self, InferenceError> {
        let device = Device::new_cuda(0).map_err(|error| {
            InferenceError::BackendUnavailable(format!("CUDA device 0 unavailable: {error}"))
        })?;
        Ok(Self::with_device(BackendKind::Cuda, device))
    }

    #[cfg(feature = "metal")]
    pub fn metal() -> Result<Self, InferenceError> {
        let device = Device::new_metal(0).map_err(|error| {
            InferenceError::BackendUnavailable(format!("Metal device 0 unavailable: {error}"))
        })?;
        Ok(Self::with_device(BackendKind::Metal, device))
    }

    fn with_device(kind: BackendKind, device: Device) -> Self {
        Self {
            kind,
            device: Arc::new(device),
            weight_cache: Arc::new(Mutex::new(WeightCache::default())),
            weight_cache_limit: DEFAULT_WEIGHT_CACHE_BYTES,
        }
    }

    fn device(&self) -> &Device {
        self.device.as_ref()
    }

    /// Returns cache hits, device uploads and accounted host+device bytes.
    pub fn weight_cache_stats(&self) -> Result<(u64, u64, usize), InferenceError> {
        let cache = self.weight_cache.lock().map_err(|_| {
            InferenceError::BackendUnavailable("GPU weight cache lock poisoned".into())
        })?;
        Ok((cache.hits, cache.uploads, cache.used_bytes))
    }

    fn weight_key(weights: &[f32], output_features: usize, input_features: usize) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        output_features.hash(&mut hasher);
        input_features.hash(&mut hasher);
        for value in weights {
            value.to_bits().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn cached_weight(
        &self,
        weights: &[f32],
        output_features: usize,
        input_features: usize,
    ) -> Result<Arc<CandleTensor>, InferenceError> {
        let key = Self::weight_key(weights, output_features, input_features);
        let host_bits: Vec<u32> = weights.iter().map(|value| value.to_bits()).collect();
        let mut cache = self.weight_cache.lock().map_err(|_| {
            InferenceError::BackendUnavailable("GPU weight cache lock poisoned".into())
        })?;

        if let Some(entry) = cache.entries.get(&key) {
            if entry.output_features == output_features
                && entry.input_features == input_features
                && entry.host_bits == host_bits
            {
                let tensor = Arc::clone(&entry.tensor);
                cache.hits = cache.hits.saturating_add(1);
                cache.touch(key);
                return Ok(tensor);
            }
            // A hash collision cannot return a tensor for different weights.
            cache.remove(key);
        }

        let tensor = CandleTensor::from_vec(
            weights.to_vec(),
            (output_features, input_features),
            self.device(),
        )
        .map_err(|error| {
            InferenceError::BackendUnavailable(format!("GPU weight upload failed: {error}"))
        })?;
        let tensor = Arc::new(tensor);
        cache.uploads = cache.uploads.saturating_add(1);

        // Account for both the exact host-side collision guard and device
        // tensor payload. Oversized entries are used once and not retained.
        let accounted_bytes = weights
            .len()
            .checked_mul(std::mem::size_of::<u32>() * 2)
            .unwrap_or(usize::MAX);
        if accounted_bytes <= self.weight_cache_limit {
            cache.insert(
                key,
                CachedWeight {
                    tensor: Arc::clone(&tensor),
                    host_bits,
                    output_features,
                    input_features,
                    accounted_bytes,
                },
                self.weight_cache_limit,
            );
        }
        Ok(tensor)
    }
}

impl ExecutionBackend for CandleGpuBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            kind: self.kind,
            supports_f16: false,
            supports_i8: false,
            // Packed INT4 is dequantized on the host; native low-bit GPU
            // kernels are not implemented.
            supports_i4: false,
            supports_streaming: true,
            device_memory_bytes: None,
        }
    }

    fn forward(&self, input: &Tensor, weights: &PackedTensor) -> Result<Tensor, InferenceError> {
        let (batch, input_features, vector_input) = match input.shape.as_slice() {
            [features] => (1, *features, true),
            [batch, features] => (*batch, *features, false),
            _ => {
                return Err(InferenceError::InvalidModel(
                    "GPU linear expects [K] or [B,K] input".into(),
                ))
            }
        };
        if input_features == 0
            || batch == 0
            || weights.elements == 0
            || weights.elements % input_features != 0
        {
            return Err(InferenceError::InvalidModel(
                "GPU linear tensor dimensions are invalid".into(),
            ));
        }
        if !weights.scale.is_finite() || weights.scale <= 0.0 || weights.zero_point != 0 {
            return Err(InferenceError::InvalidModel(
                "GPU INT4 weights require a positive scale and zero point zero".into(),
            ));
        }
        if weights.data.len() != weights.elements.div_ceil(2) {
            return Err(InferenceError::InvalidModel(
                "GPU INT4 packed buffer length is invalid".into(),
            ));
        }

        let output_features = weights.elements / input_features;
        let mut dense_weights = Vec::with_capacity(weights.elements);
        for index in 0..weights.elements {
            let packed = weights.data[index / 2];
            let nibble = if index % 2 == 0 {
                packed & 0x0f
            } else {
                packed >> 4
            };
            let signed = if nibble & 0x08 != 0 {
                i32::from(nibble) - 16
            } else {
                i32::from(nibble)
            };
            dense_weights.push(signed as f32 * weights.scale);
        }

        let lhs =
            CandleTensor::from_vec(input.values.clone(), (batch, input_features), self.device())
                .map_err(|error| {
                    InferenceError::BackendUnavailable(format!("GPU input upload failed: {error}"))
                })?;
        let rhs = self.cached_weight(&dense_weights, output_features, input_features)?;
        let output = lhs
            .matmul(&rhs.t().map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU weight transpose failed: {error}"))
            })?)
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!(
                    "GPU matrix multiplication failed: {error}"
                ))
            })?;
        let values = output
            .flatten_all()
            .and_then(|flat| flat.to_vec1::<f32>())
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU result download failed: {error}"))
            })?;
        let shape = if vector_input {
            vec![output_features]
        } else {
            vec![batch, output_features]
        };
        Tensor::new(shape, values)
    }

    fn linear_f32(
        &self,
        input: &[f32],
        weights: &[f32],
        output_features: usize,
        input_features: usize,
    ) -> Result<Vec<f32>, InferenceError> {
        let expected = output_features.checked_mul(input_features).ok_or_else(|| {
            InferenceError::InvalidModel("GPU projection dimensions overflow".into())
        })?;
        if input_features == 0
            || output_features == 0
            || input.len() != input_features
            || weights.len() != expected
            || input.iter().chain(weights).any(|value| !value.is_finite())
        {
            return Err(InferenceError::InvalidModel(
                "GPU dense projection shape or values are invalid".into(),
            ));
        }
        let lhs = CandleTensor::from_vec(input.to_vec(), (1, input_features), self.device())
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU activation upload failed: {error}"))
            })?;
        let rhs = self.cached_weight(weights, output_features, input_features)?;
        let output = lhs
            .matmul(&rhs.t().map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU transpose failed: {error}"))
            })?)
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!("GPU projection failed: {error}"))
            })?;
        output
            .flatten_all()
            .and_then(|flat| flat.to_vec1::<f32>())
            .map_err(|error| {
                InferenceError::BackendUnavailable(format!(
                    "GPU projection download failed: {error}"
                ))
            })
    }
}
