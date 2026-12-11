use crate::{ExecutionBackend, InferenceError, Tensor};
use omni_quant::PackedTensor;

#[derive(Debug, Clone, Copy)]
pub struct GenerationConfig {
    pub max_tokens: usize,
    pub temperature: f32,
}

impl Default for GenerationConfig {
    fn default() -> Self { Self { max_tokens: 128, temperature: 0.0 } }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GenerationEvent {
    Token(u32),
    Finished,
}

/// Token selection is injected; the current implementation is a streaming
/// execution hook, not a complete transformer decoder/sampler.
pub trait TokenGenerator {
    fn generate(
        &self,
        backend: &dyn ExecutionBackend,
        input: &Tensor,
        weights: &PackedTensor,
        config: GenerationConfig,
    ) -> Result<Vec<GenerationEvent>, InferenceError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct GreedyReferenceGenerator;

impl TokenGenerator for GreedyReferenceGenerator {
    fn generate(
        &self,
        backend: &dyn ExecutionBackend,
        input: &Tensor,
        weights: &PackedTensor,
        config: GenerationConfig,
    ) -> Result<Vec<GenerationEvent>, InferenceError> {
        if config.max_tokens == 0 { return Ok(vec![GenerationEvent::Finished]); }
        if !config.temperature.is_finite() || config.temperature < 0.0 {
            return Err(InferenceError::InvalidModel("temperature must be finite and non-negative".into()));
        }
        let output = backend.forward(input, weights)?;
        let score = output.values.first().copied().unwrap_or(0.0);
        let token = score.max(0.0).round() as u32;
        Ok(vec![GenerationEvent::Token(token), GenerationEvent::Finished])
    }
}
