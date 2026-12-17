use omni_inference::{
    BoundedFileModelLoader, CancellationToken, CpuBackend, EventSink, FileModelLoader,
    ExecutionBackend, GenerationConfig, GenerationEvent, GreedyReferenceGenerator, InferenceError,
    ModelLoader,
    SyncChannelEventSink, Tensor, TokenGenerator,
};
use omni_quant::quantize_i4;
use std::path::PathBuf;

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "omni-{label}-{}-{}.bin",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ))
}

#[test]
fn file_loader_reads_model_bytes_from_disk() -> Result<(), Box<dyn std::error::Error>> {
    let path = temp_path("model");
    std::fs::write(&path, [1_u8, 2, 3, 4])?;
    let model = FileModelLoader.load(&path)?;
    assert_eq!(model.bytes, vec![1, 2, 3, 4]);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn bounded_loader_rejects_oversized_model_before_reading() -> Result<(), Box<dyn std::error::Error>>
{
    let path = temp_path("oversized");
    std::fs::write(&path, [1_u8, 2, 3, 4, 5])?;
    let result = BoundedFileModelLoader::new(4).load(&path);
    assert!(matches!(
        result,
        Err(InferenceError::ModelTooLarge {
            limit: 4,
            actual: 5
        })
    ));
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn generation_hook_emits_token_then_finish() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let events = GreedyReferenceGenerator.generate(
        &CpuBackend,
        &input,
        &weights,
        GenerationConfig {
            max_tokens: 8,
            temperature: 0.0,
        },
    )?;
    assert!(matches!(
        events.as_slice(),
        [GenerationEvent::Token(_), GenerationEvent::Finished]
    ));
    Ok(())
}

#[test]
fn cancelled_generation_does_not_call_sink() -> Result<(), Box<dyn std::error::Error>> {
    struct CountingSink(usize);
    impl EventSink for CountingSink {
        fn send(&mut self, _event: GenerationEvent) -> Result<(), InferenceError> {
            self.0 += 1;
            Ok(())
        }
    }

    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let mut sink = CountingSink(0);
    let result = GreedyReferenceGenerator.generate_to_sink(
        &CpuBackend,
        &input,
        &weights,
        GenerationConfig::default(),
        &cancellation,
        &mut sink,
    );
    assert!(matches!(result, Err(InferenceError::Cancelled)));
    assert_eq!(sink.0, 0);
    Ok(())
}

#[test]
fn sink_failure_is_propagated_without_emitting_finish() -> Result<(), Box<dyn std::error::Error>> {
    struct ClosedSink;
    impl EventSink for ClosedSink {
        fn send(&mut self, _event: GenerationEvent) -> Result<(), InferenceError> {
            Err(InferenceError::OutputClosed)
        }
    }

    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let result = GreedyReferenceGenerator.generate_to_sink(
        &CpuBackend,
        &input,
        &weights,
        GenerationConfig::default(),
        &CancellationToken::new(),
        &mut ClosedSink,
    );
    assert!(matches!(result, Err(InferenceError::OutputClosed)));
    Ok(())
}

#[test]
fn bounded_channel_sink_delivers_events_in_order() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let cancellation = CancellationToken::new();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);

    let worker = std::thread::spawn(move || {
        let mut sink = SyncChannelEventSink::new(&sender);
        GreedyReferenceGenerator.generate_to_sink(
            &CpuBackend,
            &input,
            &weights,
            GenerationConfig::default(),
            &cancellation,
            &mut sink,
        )
    });

    assert!(matches!(receiver.recv()?, GenerationEvent::Token(_)));
    assert_eq!(receiver.recv()?, GenerationEvent::Finished);
    worker
        .join()
        .map_err(|_| std::io::Error::other("generation worker panicked"))??;
    Ok(())
}

#[test]
fn bounded_channel_sink_reports_disconnected_consumer() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    drop(receiver);
    let mut sink = SyncChannelEventSink::new(&sender);
    let result = GreedyReferenceGenerator.generate_to_sink(
        &CpuBackend,
        &input,
        &weights,
        GenerationConfig::default(),
        &CancellationToken::new(),
        &mut sink,
    );
    assert!(matches!(result, Err(InferenceError::OutputClosed)));
    Ok(())
}

#[test]
fn cpu_backend_forward_executes_packed_dot() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![2.0, 3.0])?;
    let weights = quantize_i4(&[1.0, 1.0])?;
    let output = CpuBackend.forward(&input, &weights)?;
    assert_eq!(output.shape, vec![1]);
    assert!(output.values[0].is_finite());
    Ok(())
}
