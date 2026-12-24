use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

struct TempModel(std::path::PathBuf);
impl Drop for TempModel {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn binary_fixture(no_eos: bool) -> Result<TempModel, Box<dyn std::error::Error>> {
    let fixture_path = format!(
        "{}/../omni-inference/tests/fixtures/tiny-transformer.omni.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let fixture: Value = serde_json::from_slice(&fs::read(fixture_path)?)?;
    let mut config = fixture
        .get("config")
        .ok_or("fixture config missing")?
        .clone();
    if no_eos {
        config["eos_token_id"] = Value::Null;
    }
    let source = fixture
        .get("tensors")
        .and_then(Value::as_object)
        .ok_or("fixture tensors missing")?;
    let shapes = fixture
        .get("shapes")
        .and_then(Value::as_object)
        .ok_or("fixture tensor shapes missing")?;
    let mut descriptors = BTreeMap::new();
    let mut payload = Vec::new();
    for (name, values) in source {
        let values = values.as_array().ok_or("fixture tensor must be an array")?;
        let offset = payload.len() as u64;
        for value in values {
            let scalar = value.as_f64().ok_or("fixture value must be numeric")? as f32;
            payload.extend_from_slice(&scalar.to_le_bytes());
        }
        descriptors.insert(
            name.clone(),
            json!({
                "dtype": "F32",
                "shape": shapes.get(name).ok_or("fixture tensor shape missing")?,
                "data_offsets": [offset, payload.len() as u64]
            }),
        );
    }
    let config_text = serde_json::to_string(&config)?;
    let mut header_value = json!({ "__metadata__": { "omni.config": config_text } });
    let header_object = header_value
        .as_object_mut()
        .ok_or("header root must be an object")?;
    for (name, descriptor) in descriptors {
        header_object.insert(name, descriptor);
    }
    let mut header = serde_json::to_vec(&header_value)?;
    while header.len() % 8 != 0 {
        header.push(b' ');
    }
    let header_len = u64::try_from(header.len())?;
    let path = std::env::temp_dir().join(format!(
        "omni-worker-fixture-{}-{}.safetensors",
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

fn spawn_worker(
    model_dir: Option<&Path>,
) -> Result<std::process::Child, Box<dyn std::error::Error>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_omni-local"));
    command
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(directory) = model_dir {
        command.env("OMNI_MODEL_DIR", directory);
    }
    Ok(command.spawn()?)
}

fn model_name(model: &TempModel) -> Result<String, Box<dyn std::error::Error>> {
    Ok(model
        .0
        .file_name()
        .ok_or("fixture filename missing")?
        .to_str()
        .ok_or("fixture filename is not UTF-8")?
        .to_owned())
}

fn collect(child: &mut std::process::Child) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut output = String::new();
    child
        .stdout
        .take()
        .ok_or("worker stdout unavailable")?
        .read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());
    output
        .lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}

#[test]
fn worker_answers_ping_and_capabilities() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = spawn_worker(None)?;
    {
        let input = child.stdin.as_mut().ok_or("worker stdin unavailable")?;
        input.write_all(b"{\"v\":1,\"id\":\"p1\",\"op\":\"ping\"}\n")?;
        input.write_all(b"{\"v\":1,\"id\":\"c1\",\"op\":\"capabilities\"}\n")?;
    }
    drop(child.stdin.take());
    let frames = collect(&mut child)?;
    assert_eq!(frames[0]["id"], "p1");
    assert_eq!(frames[0]["result"]["status"], "ready");
    assert_eq!(frames[1]["id"], "c1");
    assert_eq!(frames[1]["result"]["backend"], "auto");
    assert_eq!(frames[1]["result"]["fallback_backend"], "cpu");
    assert!(frames[1]["result"]["operations"]
        .as_array()
        .is_some_and(|ops| ops.iter().any(|op| op == "generate")));
    Ok(())
}

#[test]
fn worker_streams_real_transformer_tokens_and_completion() -> Result<(), Box<dyn std::error::Error>>
{
    let model = binary_fixture(false)?;
    let filename = model_name(&model)?;
    let mut child = spawn_worker(model.0.parent())?;
    let request = json!({
        "v": 1, "id": "generation-1", "op": "generate",
        "model_path": filename, "prompt": "A", "max_tokens": 8
    });
    child
        .stdin
        .as_mut()
        .ok_or("worker stdin unavailable")?
        .write_all(format!("{}\n", serde_json::to_string(&request)?).as_bytes())?;
    drop(child.stdin.take());
    let frames = collect(&mut child)?;
    assert!(frames
        .iter()
        .any(|frame| frame["type"] == "token" && frame["id"] == "generation-1"));
    assert!(frames
        .iter()
        .any(|frame| frame["type"] == "done" && frame["id"] == "generation-1"));
    Ok(())
}

#[test]
fn worker_cancel_operation_signals_active_generation() -> Result<(), Box<dyn std::error::Error>> {
    let model = binary_fixture(true)?;
    let filename = model_name(&model)?;
    let mut child = spawn_worker(model.0.parent())?;
    let generate = json!({
        "v": 1, "id": "generation-cancel", "op": "generate",
        "model_path": filename, "prompt": "A", "max_tokens": 4096
    });
    let cancel = json!({
        "v": 1, "id": "cancel-1", "op": "cancel", "target_id": "generation-cancel"
    });
    {
        let input = child.stdin.as_mut().ok_or("worker stdin unavailable")?;
        input.write_all(
            format!(
                "{}\n{}\n",
                serde_json::to_string(&generate)?,
                serde_json::to_string(&cancel)?
            )
            .as_bytes(),
        )?;
    }
    drop(child.stdin.take());
    let frames = collect(&mut child)?;
    assert!(frames
        .iter()
        .any(|frame| frame["id"] == "cancel-1" && frame["result"]["cancelled"] == true));
    assert!(frames
        .iter()
        .any(|frame| frame["id"] == "generation-cancel" && frame["type"] == "cancelled"));
    Ok(())
}

#[test]
fn worker_rejects_oversized_frames_without_buffering_the_whole_input(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut child = spawn_worker(None)?;
    let mut frame = vec![b'x'; 1024 * 1024 + 1];
    frame.push(b'\n');
    child
        .stdin
        .as_mut()
        .ok_or("worker stdin unavailable")?
        .write_all(&frame)?;
    drop(child.stdin.take());
    let frames = collect(&mut child)?;
    assert_eq!(frames[0]["error"]["code"], "frame_too_large");
    Ok(())
}

#[test]
fn worker_rejects_model_paths_outside_configured_directory(
) -> Result<(), Box<dyn std::error::Error>> {
    let model = binary_fixture(false)?;
    let mut child = spawn_worker(model.0.parent())?;
    let request = json!({
        "v": 1, "id": "path-traversal", "op": "generate",
        "model_path": "../outside.safetensors", "prompt": "A", "max_tokens": 1
    });
    let mut frame = serde_json::to_vec(&request)?;
    frame.push(10);
    child
        .stdin
        .as_mut()
        .ok_or("worker stdin unavailable")?
        .write_all(&frame)?;
    drop(child.stdin.take());
    let frames = collect(&mut child)?;
    assert!(
        frames.iter().any(|frame| {
            frame["id"] == "path-traversal"
                && frame["type"] == "error"
                && frame["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("relative to OMNI_MODEL_DIR"))
        }),
        "unexpected path traversal frames: {frames:?}"
    );
    Ok(())
}
