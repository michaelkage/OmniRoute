use omni_inference::{BackendKind, CpuBackend, ExecutionBackend};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

const PROTOCOL_VERSION: u64 = 1;
const MAX_FRAME_BYTES: usize = 1024 * 1024;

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

fn read_bounded_line(
    reader: &mut impl BufRead,
) -> io::Result<Option<(Vec<u8>, bool)>> {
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

            if let Some(newline) = available.iter().position(|byte| *byte == b'\\n') {
                if !oversized && line.len().saturating_add(newline) <= MAX_FRAME_BYTES {
                    line.extend_from_slice(&available[..newline]);
                } else {
                    oversized = true;
                }
                (newline + 1, true)
            } else {
                if !oversized
                    && line.len().saturating_add(available.len()) <= MAX_FRAME_BYTES
                {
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

fn worker() -> io::Result<()> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut stdout = io::stdout().lock();
    loop {
        let (line, oversized) = match read_bounded_line(&mut input)? {
            Some(frame) => frame,
            None => break,
        };
        if oversized {
            write_frame(
                &mut stdout,
                json!({
                    "v": PROTOCOL_VERSION,
                    "id": null,
                    "type": "error",
                    "ok": false,
                    "error": {
                        "code": "frame_too_large",
                        "message": "request exceeds 1 MiB"
                    }
                }),
            )?;
            continue;
        }
        let line = match String::from_utf8(line) {
            Ok(line) => line,
            Err(_) => {
                write_frame(
                    &mut stdout,
                    json!({
                        "v": PROTOCOL_VERSION,
                        "id": null,
                        "type": "error",
                        "ok": false,
                        "error": {
                            "code": "invalid_utf8",
                            "message": "request frame must be UTF-8"
                        }
                    }),
                )?;
                continue;
            }
        };
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => {
                write_frame(
                    &mut stdout,
                    json!({
                        "v": PROTOCOL_VERSION,
                        "id": null,
                        "type": "error",
                        "ok": false,
                        "error": {
                            "code": "invalid_json",
                            "message": "request must be one JSON object per line"
                        }
                    }),
                )?;
                continue;
            }
        };
        let id = request.get("id").and_then(Value::as_str).unwrap_or("");
        let version = request.get("v").and_then(Value::as_u64);
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() || version != Some(PROTOCOL_VERSION) {
            write_frame(
                &mut stdout,
                json!({
                    "v": PROTOCOL_VERSION,
                    "id": id,
                    "type": "error",
                    "ok": false,
                    "error": {
                        "code": "invalid_envelope",
                        "message": "v=1 and a non-empty string id are required"
                    }
                }),
            )?;
            continue;
        }

        let response = match op {
            "ping" => json!({
                "v": 1,
                "id": id,
                "type": "result",
                "ok": true,
                "result": { "status": "ready" }
            }),
            "capabilities" => {
                let capabilities = CpuBackend.capabilities();
                json!({
                    "v": 1,
                    "id": id,
                    "type": "result",
                    "ok": true,
                    "result": {
                        "backend": format!("{:?}", BackendKind::Cpu).to_lowercase(),
                        "supports_i4": capabilities.supports_i4,
                        "supports_streaming": capabilities.supports_streaming,
                        "operations": ["ping", "capabilities", "cancel"]
                    }
                })
            }
            "cancel" => {
                let target = request
                    .get("target_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if target.is_empty() {
                    json!({
                        "v": 1,
                        "id": id,
                        "type": "error",
                        "ok": false,
                        "error": {
                            "code": "invalid_argument",
                            "message": "target_id is required"
                        }
                    })
                } else {
                    json!({
                        "v": 1,
                        "id": id,
                        "type": "result",
                        "ok": true,
                        "result": {
                            "target_id": target,
                            "cancelled": false,
                            "state": "idle"
                        }
                    })
                }
            }
            "generate" => json!({
                "v": 1,
                "id": id,
                "type": "error",
                "ok": false,
                "error": {
                    "code": "unsupported_operation",
                    "message": "generation is unavailable until a model format, tokenizer and transformer decoder are registered"
                }
            }),
            _ => json!({
                "v": 1,
                "id": id,
                "type": "error",
                "ok": false,
                "error": {
                    "code": "unsupported_operation",
                    "message": "unknown operation"
                }
            }),
        };
        write_frame(&mut stdout, response)?;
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
        Some("version") | None => {
            println!("OmniRoute local runtime {}", env!("CARGO_PKG_VERSION"));
        }
        Some(command) => {
            eprintln!("unknown command: {command}");
            eprintln!("usage: omni-local [version|backend|worker]");
            std::process::exit(2);
        }
    }
}
