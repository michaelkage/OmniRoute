use omni_inference::{
    load_omni_model, ArchitectureRegistry, AutoregressiveGreedyGenerator, ByteTokenizer,
    CancellationToken, EventSink, GenerationConfig, GenerationEvent, InferenceError,
    ModelLoadLimits, TokenizerRegistry,
};
use std::path::Path;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiny-transformer.omni.json");

struct Events(Vec<GenerationEvent>);
impl EventSink for Events {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
        self.0.push(event);
        Ok(())
    }
}

#[test]
fn tiny_model_loads_dispatches_tokenizes_and_generates() -> Result<(), Box<dyn std::error::Error>> {
    let model = load_omni_model(Path::new(FIXTURE), ModelLoadLimits::default())?;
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
fn parser_rejects_file_larger_than_configured_budget() {
    let result = load_omni_model(
        Path::new(FIXTURE),
        ModelLoadLimits { max_file_bytes: 64, ..ModelLoadLimits::default() },
    );
    assert!(matches!(result, Err(InferenceError::ModelTooLarge { .. })));
}

#[test]
fn tokenizer_registry_rejects_duplicates_and_unknown_ids() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TokenizerRegistry::new();
    registry.register("bytes", ByteTokenizer)?;
    assert!(registry.register("bytes", ByteTokenizer).is_err());
    assert!(registry.resolve("missing").is_err());
    Ok(())
}
