use crate::metrics::{GenerationMetrics, GenerationMetricsRecorder};
use crate::{CancellationToken, EventSink, GenerationConfig, GenerationEvent, InferenceError};

/// A model-specific autoregressive step. Implementations return one logit per
/// vocabulary token for the supplied context. The decoder owns model execution;
/// this crate owns deterministic greedy selection and generation lifecycle.
pub trait TokenDecoder: Send + Sync {
    fn next_token_logits(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError>;

    /// Session-aware entry point for decoders with incremental state such as
    /// KV caches. Stateless implementations inherit the reference behavior.
    fn next_token_logits_for(
        &self,
        _generation_id: u64,
        context: &[u32],
    ) -> Result<Vec<f32>, InferenceError> {
        self.next_token_logits(context)
    }

    /// Releases all per-generation state. Stateless implementations do nothing.
    fn end_sequence(&self, _generation_id: u64) {}
}

/// Deterministic autoregressive greedy decoding. Ties resolve to the lowest
/// token ID. Context is bounded by max_context_tokens; when full, the oldest
/// token is evicted before the next model step.
#[derive(Debug, Clone, Copy, Default)]
pub struct AutoregressiveGreedyGenerator;

impl AutoregressiveGreedyGenerator {
    /// Runs generation while collecting first-token latency, token throughput,
    /// process RSS and cooperative-cancellation outcome.
    // These arguments are independent runtime resources/configuration; grouping
    // them would obscure the low-level decoder/sink/cancellation contract.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_to_sink_with_metrics(
        &self,
        decoder: &dyn TokenDecoder,
        initial_context: &[u32],
        config: GenerationConfig,
        max_context_tokens: usize,
        eos_token_id: Option<u32>,
        cancellation: &CancellationToken,
        sink: &mut dyn EventSink,
        metrics: &mut GenerationMetrics,
    ) -> Result<(), InferenceError> {
        struct MeasuringSink<'a> {
            inner: &'a mut dyn EventSink,
            recorder: &'a mut GenerationMetricsRecorder,
        }

        impl EventSink for MeasuringSink<'_> {
            fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
                self.inner.send(event.clone())?;
                if matches!(event, GenerationEvent::Token(_)) {
                    self.recorder.record_token();
                }
                Ok(())
            }
        }

        let mut recorder = GenerationMetrics::begin(initial_context.len());
        let result = {
            let mut measuring_sink = MeasuringSink {
                inner: sink,
                recorder: &mut recorder,
            };
            self.generate_to_sink(
                decoder,
                initial_context,
                config,
                max_context_tokens,
                eos_token_id,
                cancellation,
                &mut measuring_sink,
            )
        };
        *metrics = recorder.finish(matches!(&result, Err(InferenceError::Cancelled)));
        result
    }

    // Keep the low-level execution contract explicit rather than hiding mutable
    // runtime resources in a builder with implicit defaults.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_to_sink(
        &self,
        decoder: &dyn TokenDecoder,
        initial_context: &[u32],
        config: GenerationConfig,
        max_context_tokens: usize,
        eos_token_id: Option<u32>,
        cancellation: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<(), InferenceError> {
        let generation_id = cancellation.generation_id();
        let result = (|| -> Result<(), InferenceError> {
            cancellation.check()?;
            if max_context_tokens == 0 {
                return Err(InferenceError::InvalidModel(
                    "max_context_tokens must be greater than zero".into(),
                ));
            }
            if !config.temperature.is_finite() || config.temperature != 0.0 {
                return Err(InferenceError::InvalidModel(
                    "autoregressive greedy decoding requires temperature = 0".into(),
                ));
            }

            // Copy only the retained suffix. Copying the complete caller context and
            // truncating afterward temporarily duplicates an arbitrarily large prompt,
            // defeating the configured context-memory bound.
            let keep_from = initial_context.len().saturating_sub(max_context_tokens);
            let mut context = initial_context[keep_from..].to_vec();

            for _ in 0..config.max_tokens {
                cancellation.check()?;
                let logits = decoder.next_token_logits_for(generation_id, &context)?;
                cancellation.check()?;

                let mut best: Option<(usize, f32)> = None;
                for (token_id, logit) in logits.iter().copied().enumerate() {
                    if !logit.is_finite() {
                        continue;
                    }
                    if best.map_or(true, |(_, best_logit)| logit > best_logit) {
                        best = Some((token_id, logit));
                    }
                }
                let (token_id, _) = best.ok_or_else(|| {
                    InferenceError::InvalidModel("decoder returned no finite token logits".into())
                })?;
                let token = u32::try_from(token_id).map_err(|_| {
                    InferenceError::InvalidModel("vocabulary token ID exceeds u32".into())
                })?;

                cancellation.check()?;
                sink.send(GenerationEvent::Token(token))?;
                if eos_token_id == Some(token) {
                    break;
                }

                if context.len() == max_context_tokens {
                    context.remove(0);
                }
                context.push(token);
            }

            cancellation.check()?;
            sink.send(GenerationEvent::Finished)
        })();
        decoder.end_sequence(generation_id);
        result
    }
}
