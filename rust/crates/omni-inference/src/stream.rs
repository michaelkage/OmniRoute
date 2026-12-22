use crate::{ExecutionBackend, InferenceError, Tensor};
use omni_quant::PackedTensor;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::SyncSender,
    Arc,
};

static NEXT_GENERATION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy)]
pub struct GenerationConfig {
    pub max_tokens: usize,
    pub temperature: f32,
}

impl Default for GenerationConfig {
    fn default() -> Self {
        Self {
            max_tokens: 128,
            temperature: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GenerationEvent {
    Token(u32),
    Finished,
}

/// A cloneable cancellation handle. Cancellation is cooperative and is checked
/// before backend execution and before each event is delivered.
#[derive(Debug, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
    generation_id: u64,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            generation_id: NEXT_GENERATION_ID.fetch_add(1, Ordering::Relaxed).max(1),
        }
    }

    pub(crate) fn generation_id(&self) -> u64 {
        self.generation_id
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> Result<(), InferenceError> {
        if self.is_cancelled() {
            Err(InferenceError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Implementations may block while delivering an event. A bounded synchronous
/// channel is a natural adapter: send blocks when the consumer is behind,
/// applying backpressure without an async-runtime dependency.
pub trait EventSink {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError>;
}

/// Adapter for std::sync::mpsc::sync_channel. Its send operation blocks when
/// the bounded queue is full, providing real producer backpressure.
pub struct SyncChannelEventSink<'a> {
    sender: &'a SyncSender<GenerationEvent>,
}

impl<'a> SyncChannelEventSink<'a> {
    pub const fn new(sender: &'a SyncSender<GenerationEvent>) -> Self {
        Self { sender }
    }
}

impl EventSink for SyncChannelEventSink<'_> {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
        self.sender
            .send(event)
            .map_err(|_| InferenceError::OutputClosed)
    }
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

impl GreedyReferenceGenerator {
    /// Emits events directly to a caller-owned sink. The sink controls buffering;
    /// use a bounded channel-backed sink to impose a hard queue limit.
    pub fn generate_to_sink(
        &self,
        backend: &dyn ExecutionBackend,
        input: &Tensor,
        weights: &PackedTensor,
        config: GenerationConfig,
        cancellation: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<(), InferenceError> {
        cancellation.check()?;
        if !config.temperature.is_finite() || config.temperature < 0.0 {
            return Err(InferenceError::InvalidModel(
                "temperature must be finite and non-negative".into(),
            ));
        }

        if config.max_tokens == 0 {
            cancellation.check()?;
            return sink.send(GenerationEvent::Finished);
        }

        let output = backend.forward(input, weights)?;
        cancellation.check()?;
        let score = output.values.first().copied().unwrap_or(0.0);
        let token = score.max(0.0).round() as u32;

        cancellation.check()?;
        sink.send(GenerationEvent::Token(token))?;
        cancellation.check()?;
        sink.send(GenerationEvent::Finished)
    }
}

impl TokenGenerator for GreedyReferenceGenerator {
    fn generate(
        &self,
        backend: &dyn ExecutionBackend,
        input: &Tensor,
        weights: &PackedTensor,
        config: GenerationConfig,
    ) -> Result<Vec<GenerationEvent>, InferenceError> {
        struct VecSink(Vec<GenerationEvent>);
        impl EventSink for VecSink {
            fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
                self.0.push(event);
                Ok(())
            }
        }

        let mut sink = VecSink(Vec::new());
        self.generate_to_sink(
            backend,
            input,
            weights,
            config,
            &CancellationToken::new(),
            &mut sink,
        )?;
        Ok(sink.0)
    }
}
