use omni_inference::{
    load_safetensors_model, ArchitectureRegistry, AutoregressiveGreedyGenerator, ByteTokenizer,
    CancellationToken, EventSink, GenerationConfig, GenerationEvent, InferenceError,
    ModelLoadLimits, TokenizerRegistry,
};
#[cfg(any(feature = "cuda", feature = "metal"))]
use omni_inference::{
    resolve_execution_backend, CpuBackend, DeviceRequest, ExecutionBackend,
};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
const FIXTURE: &[u8] = include_bytes!("fixtures/tiny-transformer.safetensors");
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

struct TempModel(PathBuf);
impl Drop for TempModel {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_binary_fixture() -> Result<TempModel, Box<dyn std::error::Error>> {
    let path = std::env::temp_dir().join(format!(
        "omni-transformer-fixture-{}-{}.safetensors",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&path)?;
    file.write_all(FIXTURE)?;
    file.sync_all()?;
    Ok(TempModel(path))
}

struct Events(Vec<GenerationEvent>);
impl EventSink for Events {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
        self.0.push(event);
        Ok(())
    }
}

#[test]
fn tiny_model_loads_dispatches_tokenizes_and_generates() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = write_binary_fixture()?;
    let model = load_safetensors_model(&fixture.0, ModelLoadLimits::default())?;
    assert_eq!(model.config.architecture, "llama");

    let registry = ArchitectureRegistry::new();
    assert!(registry.supports("llama"));
    let eos = model.config.eos_token_id;
    let decoder = registry.build(model, 4096)?;

    let mut tokenizers = TokenizerRegistry::new();
    tokenizers.register("byte", ByteTokenizer)?;
    let tokenizer = tokenizers.resolve("byte")?;
    let prompt = tokenizer.encode("A")?;
    assert_eq!(prompt, vec![65]);

    let logits = decoder.next_token_logits(&prompt)?;
    assert_eq!(logits.len(), 256);

    assert_eq!(
        logits
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(id, _)| id),
        Some(0)
    );

    let cached_first = decoder.next_token_logits_for(42, &prompt)?;
    let cached_second = decoder.next_token_logits_for(42, &[65, 0])?;
    let fresh_second = decoder.next_token_logits_for(43, &[65, 0])?;
    assert_eq!(cached_first, logits);
    assert_eq!(cached_second.len(), fresh_second.len());
    assert!(cached_second
        .iter()
        .zip(fresh_second.iter())
        .all(|(left, right)| (left - right).abs() < 1.0e-6));
    decoder.end_sequence(42);
    decoder.end_sequence(43);

    let mut events = Events(Vec::new());
    AutoregressiveGreedyGenerator.generate_to_sink(
        decoder.as_ref(),
        &prompt,
        GenerationConfig {
            max_tokens: 8,
            temperature: 0.0,
        },
        16,
        eos,
        &CancellationToken::new(),
        &mut events,
    )?;
    assert_eq!(
        events.0,
        vec![GenerationEvent::Token(0), GenerationEvent::Finished]
    );
    Ok(())
}

#[test]
fn parser_rejects_file_larger_than_configured_budget() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = write_binary_fixture()?;
    let result = load_safetensors_model(
        &fixture.0,
        ModelLoadLimits {
            max_file_bytes: 64,
            ..ModelLoadLimits::default()
        },
    );
    assert!(matches!(result, Err(InferenceError::ModelTooLarge { .. })));
    Ok(())
}

#[test]
fn tokenizer_registry_rejects_duplicates_and_unknown_ids() -> Result<(), Box<dyn std::error::Error>>
{
    let mut registry = TokenizerRegistry::new();
    registry.register("bytes", ByteTokenizer)?;
    assert!(registry.register("bytes", ByteTokenizer).is_err());
    assert!(registry.resolve("missing").is_err());
    Ok(())
}

#[cfg(any(feature = "cuda", feature = "metal"))]
fn accelerator_logits_match_cpu(
    request: DeviceRequest,
    require_device: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let accelerator = match resolve_execution_backend(request) {
        Ok(backend) => backend,
        Err(error) if !require_device => {
            eprintln!("Skipping accelerator parity test: {error}");
            return Ok(());
        }
        Err(error) => return Err(Box::new(error)),
    };

    // Exercise a nontrivial dense projection independently of the tiny
    // fixture's two-wide hidden dimension.
    let projection_input: Vec<f32> = (0..64)
        .map(|index| ((index as f32) * 0.017).sin())
        .collect();
    let projection_weights: Vec<f32> = (0..64 * 64)
        .map(|index| ((index as f32) * 0.0031).cos() * 0.02)
        .collect();
    let cpu_projection = CpuBackend.linear_f32(
        &projection_input,
        &projection_weights,
        64,
        64,
    )?;
    let accelerator_projection = accelerator.linear_f32(
        &projection_input,
        &projection_weights,
        64,
        64,
    )?;
    for (index, (cpu, gpu)) in cpu_projection.iter().zip(&accelerator_projection).enumerate() {
        assert!(
            (cpu - gpu).abs() <= 1.0e-4,
            "accelerator projection value {index} differs: CPU={cpu}, accelerator={gpu}"
        );
    }

    let cpu_fixture = write_binary_fixture()?;
    let cpu_model = load_safetensors_model(&cpu_fixture.0, ModelLoadLimits::default())?;
    let registry = ArchitectureRegistry::new();
    let cpu_decoder = registry.build(cpu_model, 4096)?;
    let cpu_logits = cpu_decoder.next_token_logits(&[65])?;

    let gpu_fixture = write_binary_fixture()?;
    let gpu_model = load_safetensors_model(&gpu_fixture.0, ModelLoadLimits::default())?;
    let gpu_decoder = registry.build_with_backend(gpu_model, 4096, accelerator)?;
    let accelerator_logits = gpu_decoder.next_token_logits(&[65])?;

    assert_eq!(cpu_logits.len(), accelerator_logits.len());
    for (index, (cpu, gpu)) in cpu_logits.iter().zip(&accelerator_logits).enumerate() {
        assert!(
            (cpu - gpu).abs() <= 1.0e-4,
            "accelerator logit {index} differs: CPU={cpu}, accelerator={gpu}"
        );
    }
    Ok(())
}

#[cfg(feature = "metal")]
#[test]
fn metal_transformer_logits_match_cpu_when_device_is_available(
) -> Result<(), Box<dyn std::error::Error>> {
    accelerator_logits_match_cpu(DeviceRequest::Metal, false)
}

#[cfg(feature = "cuda")]
#[test]
fn cuda_transformer_logits_match_cpu_when_device_is_available(
) -> Result<(), Box<dyn std::error::Error>> {
    accelerator_logits_match_cpu(DeviceRequest::Cuda, true)
}
