use omni_inference::{
    load_omni_model, ArchitectureRegistry, AutoregressiveGreedyGenerator, ByteTokenizer,
    CancellationToken, EventSink, GenerationConfig, GenerationEvent, InferenceError,
    ModelLoadLimits, TokenizerRegistry,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const FIXTURE: &str = include_str!("fixtures/tiny-transformer.omni.json");
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

struct TempModel(PathBuf);
impl Drop for TempModel {
    fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
}

fn write_binary_fixture() -> Result<TempModel, Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let config = fixture.get("config").ok_or("fixture config missing")?.clone();
    let source_tensors = fixture.get("tensors").and_then(Value::as_object).ok_or("fixture tensors missing")?;
    let mut descriptors = BTreeMap::new();
    let mut payload = Vec::new();
    for (name, values) in source_tensors {
        let values = values.as_array().ok_or("fixture tensor must be an array")?;
        let offset = payload.len() as u64;
        for value in values {
            let scalar = value.as_f64().ok_or("fixture tensor value must be numeric")? as f32;
            payload.extend_from_slice(&scalar.to_le_bytes());
        }
        descriptors.insert(name.clone(), json!({
            "dtype": "F32",
            "shape": [values.len()],
            "data_offsets": [offset, payload.len() as u64]
        }));
    }
    let config_text = serde_json::to_string(&config)?;
    let mut header_value = json!({ "__metadata__": { "omni.config": config_text } });
    let header_object = header_value.as_object_mut().ok_or("header root must be an object")?;
    for (name, descriptor) in descriptors {
        header_object.insert(name, descriptor);
    }
    let mut header = serde_json::to_vec(&header_value)?;
    // Safetensors headers are padded with spaces to an 8-byte boundary.
    while header.len() % 8 != 0 { header.push(b' '); }
    let header_len = u64::try_from(header.len())?;
    let path = std::env::temp_dir().join(format!(
        "omni-transformer-fixture-{}-{}.safetensors",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&path)?;
    file.write_all(&header_len.to_le_bytes())?;
    file.write_all(&header)?;
    file.write_all(&payload)?;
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
    let model = load_omni_model(&fixture.0, ModelLoadLimits::default())?;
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
    assert_eq!(logits.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(id, _)| id), Some(0));

    let mut events = Events(Vec::new());
    AutoregressiveGreedyGenerator.generate_to_sink(
        decoder.as_ref(),
        &prompt,
        GenerationConfig { max_tokens: 8, temperature: 0.0 },
        16,
        eos,
        &CancellationToken::new(),
        &mut events,
    )?;
    assert_eq!(events.0, vec![GenerationEvent::Token(0), GenerationEvent::Finished]);
    Ok(())
}

#[test]
fn parser_rejects_file_larger_than_configured_budget() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = write_binary_fixture()?;
    let result = load_omni_model(
        &fixture.0,
        ModelLoadLimits { max_file_bytes: 64, ..ModelLoadLimits::default() },
    );
    assert!(matches!(result, Err(InferenceError::ModelTooLarge { .. })));
    Ok(())
}

#[test]
fn tokenizer_registry_rejects_duplicates_and_unknown_ids() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TokenizerRegistry::new();
    registry.register("bytes", ByteTokenizer)?;
    assert!(registry.register("bytes", ByteTokenizer).is_err());
    assert!(registry.resolve("missing").is_err());
    Ok(())
}
