#[cfg(feature = "hf-tokenizers")]
use omni_inference::HuggingFaceTokenizer;
use omni_inference::{
    load_safetensors_model, resolve_execution_backend, ArchitectureRegistry,
    AutoregressiveGreedyGenerator, BackendKind, ByteTokenizer, CancellationToken, CpuBackend,
    DeviceRequest, EventSink, ExecutionBackend, GenerationConfig, GenerationEvent, InferenceError,
    ModelLoadLimits, Tokenizer, TokenizerRegistry,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const PROTOCOL_VERSION: u64 = 1;
const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_GENERATION_TOKENS: usize = 4096;
const MAX_ACTIVE_GENERATIONS: usize = 1;

fn write_frame(output: &mut impl Write, frame: Value) -> io::Result<()> {
    let encoded = serde_json::to_vec(&frame)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if encoded.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response frame exceeds 1 MiB",
        ));
    }
    output.write_all(&encoded)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn read_bounded_line(reader: &mut impl BufRead) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut line = Vec::with_capacity(4096);
    let mut oversized = false;
    loop {
        let (consumed, complete) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                if line.is_empty() && !oversized {
                    return Ok(None);
                }
                return Ok(Some((line, oversized)));
            }
            if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
                if !oversized && line.len().saturating_add(newline) <= MAX_FRAME_BYTES {
                    line.extend_from_slice(&available[..newline]);
                } else {
                    oversized = true;
                }
                (newline + 1, true)
            } else {
                if !oversized && line.len().saturating_add(available.len()) <= MAX_FRAME_BYTES {
                    line.extend_from_slice(available);
                } else {
                    oversized = true;
                }
                (available.len(), false)
            }
        };
        reader.consume(consumed);
        if complete {
            return Ok(Some((line, oversized)));
        }
    }
}

struct JsonEventSink {
    request_id: String,
    sender: SyncSender<Value>,
    tokenizer: Arc<dyn Tokenizer>,
}

impl EventSink for JsonEventSink {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
        let frame = match event {
            GenerationEvent::Token(token) => {
                let text = self.tokenizer.decode(&[token])?;
                json!({
                    "v": PROTOCOL_VERSION,
                    "id": self.request_id,
                    "type": "token",
                    "ok": true,
                    "token_id": token,
                    "text": text
                })
            }
            GenerationEvent::Finished => json!({
                "v": PROTOCOL_VERSION,
                "id": self.request_id,
                "type": "done",
                "ok": true
            }),
        };
        self.sender
            .send(frame)
            .map_err(|_| InferenceError::OutputClosed)
    }
}

fn resolve_model_path(requested: &Path) -> Result<PathBuf, InferenceError> {
    if requested.is_absolute()
        || requested.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(InferenceError::InvalidModel(
            "model_path must be relative to OMNI_MODEL_DIR".into(),
        ));
    }
    let root = std::env::var_os("OMNI_MODEL_DIR")
        .ok_or_else(|| InferenceError::InvalidModel("OMNI_MODEL_DIR is not configured".into()))?;
    let root = std::fs::canonicalize(PathBuf::from(root))?;
    let candidate = std::fs::canonicalize(root.join(requested))?;
    if !candidate.starts_with(&root) {
        return Err(InferenceError::InvalidModel(
            "model_path resolves outside OMNI_MODEL_DIR".into(),
        ));
    }
    if !candidate.is_file() {
        return Err(InferenceError::InvalidModel(
            "model_path is not a regular file".into(),
        ));
    }
    Ok(candidate)
}

fn spawn_generation(
    request_id: String,
    model_path: PathBuf,
    prompt: String,
    max_tokens: usize,
    backend_name: String,
    cancellation: CancellationToken,
    event_sender: SyncSender<Value>,
) {
    thread::spawn(move || {
        let result = (|| -> Result<(), InferenceError> {
            let model_path = resolve_model_path(&model_path)?;
            let model = load_safetensors_model(&model_path, ModelLoadLimits::default())?;
            let config = model.config.clone();
            let registry = ArchitectureRegistry::new();
            let device = match backend_name.as_str() {
                "auto" => DeviceRequest::Auto,
                "cpu" => DeviceRequest::Cpu,
                "cuda" => DeviceRequest::Cuda,
                "metal" => DeviceRequest::Metal,
                "vulkan" => DeviceRequest::Vulkan,
                other => {
                    return Err(InferenceError::InvalidModel(format!(
                        "unknown backend {other}"
                    )))
                }
            };
            let backend = resolve_execution_backend(device)?;
            let decoder = registry.build_with_backend(
                model,
                config
                    .max_sequence_length
                    .saturating_mul(config.hidden_size)
                    .saturating_mul(8)
                    .saturating_mul(config.num_layers),
                backend,
            )?;

            let mut tokenizer_registry = TokenizerRegistry::new();
            tokenizer_registry.register("byte", ByteTokenizer)?;
            if config.tokenizer_id == "hf-tokenizer-json" {
                #[cfg(feature = "hf-tokenizers")]
                {
                    let model_directory = model_path.parent().ok_or_else(|| {
                        InferenceError::InvalidModel(
                            "model checkpoint has no parent directory".into(),
                        )
                    })?;
                    let tokenizer_path =
                        std::fs::canonicalize(model_directory.join("tokenizer.json"))?;
                    if !tokenizer_path.starts_with(model_directory) {
                        return Err(InferenceError::InvalidModel(
                            "tokenizer.json resolves outside the model directory".into(),
                        ));
                    }
                    let tokenizer = HuggingFaceTokenizer::from_file(&tokenizer_path)?;
                    tokenizer_registry.register_shared("hf-tokenizer-json", Arc::new(tokenizer))?;
                }
                #[cfg(not(feature = "hf-tokenizers"))]
                {
                    return Err(InferenceError::BackendUnavailable(
                        "this worker was built without the hf-tokenizers feature".into(),
                    ));
                }
            }
            let tokenizer = tokenizer_registry.resolve(&config.tokenizer_id)?;
            let prompt_tokens = tokenizer.encode(&prompt)?;
            if prompt_tokens.is_empty() {
                return Err(InferenceError::InvalidModel(
                    "prompt must tokenize to at least one token".into(),
                ));
            }
            if prompt_tokens.len() > config.max_sequence_length {
                return Err(InferenceError::InvalidModel(
                    "prompt exceeds model context length".into(),
                ));
            }
            if prompt_tokens
                .iter()
                .any(|token| *token as usize >= config.vocab_size)
            {
                return Err(InferenceError::InvalidModel(
                    "tokenizer emitted an ID outside model vocabulary".into(),
                ));
            }

            let mut sink = JsonEventSink {
                request_id: request_id.clone(),
                sender: event_sender.clone(),
                tokenizer,
            };
            AutoregressiveGreedyGenerator.generate_to_sink(
                decoder.as_ref(),
                &prompt_tokens,
                GenerationConfig {
                    max_tokens,
                    temperature: 0.0,
                },
                config.max_sequence_length,
                config.eos_token_id,
                &cancellation,
                &mut sink,
            )
        })();

        if let Err(error) = result {
            let (kind, code) = if matches!(error, InferenceError::Cancelled) {
                ("cancelled", "generation_cancelled")
            } else {
                ("error", "generation_failed")
            };
            let _ = event_sender.send(json!({
                "v": PROTOCOL_VERSION,
                "id": request_id,
                "type": kind,
                "ok": false,
                "error": { "code": code, "message": error.to_string() }
            }));
        }
    });
}

fn worker() -> io::Result<()> {
    let (request_sender, request_receiver) = mpsc::sync_channel::<(Vec<u8>, bool)>(32);
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        while let Ok(Some(frame)) = read_bounded_line(&mut reader) {
            if request_sender.send(frame).is_err() {
                break;
            }
        }
    });

    let (event_sender, event_receiver) = mpsc::sync_channel::<Value>(64);
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut active: HashMap<String, CancellationToken> = HashMap::new();
    let mut input_closed = false;

    loop {
        match request_receiver.recv_timeout(Duration::from_millis(2)) {
            Ok((_, true)) => write_frame(
                &mut output,
                json!({
                    "v": PROTOCOL_VERSION, "id": null, "type": "error", "ok": false,
                    "error": { "code": "frame_too_large", "message": "request exceeds 1 MiB" }
                }),
            )?,
            Ok((line, false)) => {
                let parsed = String::from_utf8(line)
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "request frame must be UTF-8")
                    })
                    .and_then(|line| {
                        serde_json::from_str::<Value>(&line)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
                    });
                let request = match parsed {
                    Ok(value) => value,
                    Err(error) => {
                        write_frame(
                            &mut output,
                            json!({
                                "v": PROTOCOL_VERSION, "id": null, "type": "error", "ok": false,
                                "error": { "code": "invalid_request", "message": error.to_string() }
                            }),
                        )?;
                        continue;
                    }
                };
                let id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let version = request.get("v").and_then(Value::as_u64);
                let operation = request.get("op").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() || version != Some(PROTOCOL_VERSION) {
                    write_frame(
                        &mut output,
                        json!({
                            "v": PROTOCOL_VERSION, "id": id, "type": "error", "ok": false,
                            "error": { "code": "invalid_envelope", "message": "v=1 and a non-empty string id are required" }
                        }),
                    )?;
                    continue;
                }

                match operation {
                    "ping" => write_frame(
                        &mut output,
                        json!({
                            "v": 1, "id": id, "type": "result", "ok": true,
                            "result": { "status": "ready" }
                        }),
                    )?,
                    "capabilities" => {
                        let capabilities = CpuBackend.capabilities();
                        write_frame(
                            &mut output,
                            json!({
                                "v": 1, "id": id, "type": "result", "ok": true,
                                "result": {
                                    "backend": "auto",
                                    "fallback_backend": "cpu",
                                    "supports_i4": capabilities.supports_i4,
                                    "supports_streaming": capabilities.supports_streaming,
                                    "operations": ["ping", "capabilities", "generate", "cancel"]
                                }
                            }),
                        )?;
                    }
                    "cancel" => {
                        let target = request
                            .get("target_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let cancelled = active
                            .get(target)
                            .map(|token| {
                                token.cancel();
                                true
                            })
                            .unwrap_or(false);
                        write_frame(
                            &mut output,
                            json!({
                                "v": 1, "id": id, "type": "result", "ok": true,
                                "result": { "target_id": target, "cancelled": cancelled }
                            }),
                        )?;
                    }
                    "generate" => {
                        if active.contains_key(&id) {
                            write_frame(
                                &mut output,
                                json!({
                                    "v": 1, "id": id, "type": "error", "ok": false,
                                    "error": { "code": "duplicate_request_id", "message": "request ID is already active" }
                                }),
                            )?;
                            continue;
                        }
                        if active.len() >= MAX_ACTIVE_GENERATIONS {
                            write_frame(
                                &mut output,
                                json!({
                                    "v": 1, "id": id, "type": "error", "ok": false,
                                    "error": { "code": "worker_busy", "message": "the worker already has an active generation" }
                                }),
                            )?;
                            continue;
                        }
                        let model_path = request
                            .get("model_path")
                            .and_then(Value::as_str)
                            .map(PathBuf::from);
                        let prompt = request
                            .get("prompt")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let max_tokens = match request.get("max_tokens").and_then(Value::as_u64) {
                            Some(value) => usize::try_from(value).unwrap_or(0),
                            None => 128,
                        };
                        let backend_name = request
                            .get("backend")
                            .and_then(Value::as_str)
                            .unwrap_or("auto")
                            .to_string();
                        let (Some(model_path), Some(prompt)) = (model_path, prompt) else {
                            write_frame(
                                &mut output,
                                json!({
                                    "v": 1, "id": id, "type": "error", "ok": false,
                                    "error": { "code": "invalid_argument", "message": "model_path and prompt are required" }
                                }),
                            )?;
                            continue;
                        };
                        if max_tokens == 0 || max_tokens > MAX_GENERATION_TOKENS {
                            write_frame(
                                &mut output,
                                json!({
                                    "v": 1, "id": id, "type": "error", "ok": false,
                                    "error": { "code": "invalid_argument", "message": "max_tokens must be between 1 and 4096" }
                                }),
                            )?;
                            continue;
                        }
                        let cancellation = CancellationToken::new();
                        active.insert(id.clone(), cancellation.clone());
                        spawn_generation(
                            id,
                            model_path,
                            prompt,
                            max_tokens,
                            backend_name,
                            cancellation,
                            event_sender.clone(),
                        );
                    }
                    _ => write_frame(
                        &mut output,
                        json!({
                            "v": 1, "id": id, "type": "error", "ok": false,
                            "error": { "code": "unsupported_operation", "message": "unknown operation" }
                        }),
                    )?,
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => input_closed = true,
        }

        loop {
            match event_receiver.try_recv() {
                Ok(frame) => {
                    let id = frame
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let terminal = matches!(
                        frame.get("type").and_then(Value::as_str),
                        Some("done" | "error" | "cancelled")
                    );
                    write_frame(&mut output, frame)?;
                    if terminal {
                        active.remove(&id);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if input_closed && active.is_empty() {
            break;
        }
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("backend") => {
            let capabilities = CpuBackend.capabilities();
            println!(
                "backend={:?} i4={} streaming={}",
                BackendKind::Cpu,
                capabilities.supports_i4,
                capabilities.supports_streaming
            );
        }
        Some("worker") => {
            if let Err(error) = worker() {
                eprintln!("[omni-local] worker stopped: {error}");
                std::process::exit(1);
            }
        }
        Some("version") | None => println!("OmniRoute local runtime {}", env!("CARGO_PKG_VERSION")),
        Some(command) => {
            eprintln!("unknown command: {command}");
            eprintln!("usage: omni-local [version|backend|worker]");
            std::process::exit(2);
        }
    }
}
