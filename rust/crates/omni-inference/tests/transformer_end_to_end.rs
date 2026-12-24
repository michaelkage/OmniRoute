use omni_inference::{
    load_safetensors_model, ArchitectureRegistry, AutoregressiveGreedyGenerator, ByteTokenizer,
    CancellationToken, EventSink, GenerationConfig, GenerationEvent, InferenceError,
    ModelLoadLimits, TokenizerRegistry,
};
#[cfg(any(feature = "cuda", feature = "metal"))]
use omni_inference::{resolve_execution_backend, CpuBackend, DeviceRequest, ExecutionBackend};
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
    let cpu_projection = CpuBackend.linear_f32(&projection_input, &projection_weights, 64, 64)?;
    let accelerator_projection =
        accelerator.linear_f32(&projection_input, &projection_weights, 64, 64)?;
    for (index, (cpu, gpu)) in cpu_projection
        .iter()
        .zip(&accelerator_projection)
        .enumerate()
    {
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

struct TempHuggingFaceDirectory(PathBuf);
impl Drop for TempHuggingFaceDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn loads_metadata_free_hugging_face_llama_checkpoint() -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::{json, Value};

    let source: Value = serde_json::from_str(include_str!("fixtures/tiny-transformer.omni.json"))?;
    let source_config = source.get("config").ok_or("fixture config missing")?;
    let config = json!({
        "model_type": "llama",
        "vocab_size": source_config["vocab_size"],
        "hidden_size": source_config["hidden_size"],
        "intermediate_size": source_config["intermediate_size"],
        "num_attention_heads": source_config["num_heads"],
        "num_key_value_heads": source_config["num_heads"],
        "num_hidden_layers": source_config["num_layers"],
        "max_position_embeddings": source_config["max_sequence_length"],
        "rope_theta": source_config["rope_theta"],
        "rms_norm_eps": 1.0e-6,
        "eos_token_id": source_config["eos_token_id"],
        "tie_word_embeddings": true
    });

    let directory = std::env::temp_dir().join(format!(
        "omni-hf-llama-fixture-{}-{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&directory)?;
    let _cleanup = TempHuggingFaceDirectory(directory.clone());
    fs::write(directory.join("config.json"), serde_json::to_vec(&config)?)?;

    let tensors = source
        .get("tensors")
        .and_then(Value::as_object)
        .ok_or("fixture tensors missing")?;
    let shapes = source
        .get("shapes")
        .and_then(Value::as_object)
        .ok_or("fixture tensor shapes missing")?;
    let mut header = json!({});
    let header_object = header.as_object_mut().ok_or("header must be an object")?;
    let mut payload = Vec::new();

    for (name, values) in tensors {
        if name == "output.weight" {
            continue;
        }
        let hf_name = if name == "tok_embeddings.weight" {
            "model.embed_tokens.weight".to_string()
        } else if name == "norm.weight" {
            "model.norm.weight".to_string()
        } else if name == "output.weight" {
            "lm_head.weight".to_string()
        } else if let Some(rest) = name.strip_prefix("layers.") {
            let (layer, suffix) = rest.split_once('.').ok_or("invalid layer tensor name")?;
            let suffix = match suffix {
                "attention_norm.weight" => "input_layernorm.weight",
                "attention.wq.weight" => "self_attn.q_proj.weight",
                "attention.wk.weight" => "self_attn.k_proj.weight",
                "attention.wv.weight" => "self_attn.v_proj.weight",
                "attention.wo.weight" => "self_attn.o_proj.weight",
                "ffn_norm.weight" => "post_attention_layernorm.weight",
                "feed_forward.w1.weight" => "mlp.gate_proj.weight",
                "feed_forward.w2.weight" => "mlp.down_proj.weight",
                "feed_forward.w3.weight" => "mlp.up_proj.weight",
                _ => return Err(format!("unsupported fixture tensor {name}").into()),
            };
            format!("model.layers.{layer}.{suffix}")
        } else {
            return Err(format!("unsupported fixture tensor {name}").into());
        };

        let values = values.as_array().ok_or("tensor values must be an array")?;
        let start = payload.len() as u64;
        for value in values {
            let scalar = value
                .as_f64()
                .ok_or("fixture tensor value must be numeric")? as f32;
            payload.extend_from_slice(&scalar.to_le_bytes());
        }
        header_object.insert(
            hf_name,
            json!({
                "dtype": "F32",
                "shape": shapes.get(name).ok_or("tensor shape missing")?,
                "data_offsets": [start, payload.len() as u64]
            }),
        );
    }

    let mut header_bytes = serde_json::to_vec(&header)?;
    while header_bytes.len() % 8 != 0 {
        header_bytes.push(b' ');
    }
    let model_path = directory.join("model.safetensors");
    let mut file = fs::File::create(&model_path)?;
    file.write_all(&(header_bytes.len() as u64).to_le_bytes())?;
    file.write_all(&header_bytes)?;
    file.write_all(&payload)?;
    file.sync_all()?;

    let model = load_safetensors_model(&model_path, ModelLoadLimits::default())?;
    assert_eq!(model.config.architecture, "llama");
    assert_eq!(model.config.tokenizer_id, "hf-tokenizer-json");
    assert_eq!(model.config.rms_norm_eps, 1.0e-6);
    assert!(model.tensors.contains_key("tok_embeddings.weight"));
    assert!(model.tensors.contains_key("output.weight"));
    assert!(model.tensors.contains_key("layers.0.attention.wq.weight"));

    let decoder = ArchitectureRegistry::new().build(model, 4096)?;
    assert_eq!(decoder.next_token_logits(&[65])?.len(), 256);
    Ok(())
}
