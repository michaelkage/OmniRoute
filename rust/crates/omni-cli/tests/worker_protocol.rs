use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn spawn_worker() -> Result<std::process::Child, Box<dyn std::error::Error>> {
    let child = Command::new(env!("CARGO_BIN_EXE_omni-local"))
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(child)
}

#[test]
fn worker_answers_ping_and_capabilities() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = spawn_worker()?;
    {
        let input = child.stdin.as_mut().ok_or("worker stdin unavailable")?;
        input.write_all(b"{\"v\":1,\"id\":\"p1\",\"op\":\"ping\"}\n")?;
        input.write_all(b"{\"v\":1,\"id\":\"c1\",\"op\":\"capabilities\"}\n")?;
    }
    drop(child.stdin.take());

    let mut output = String::new();
    child
        .stdout
        .take()
        .ok_or("worker stdout unavailable")?
        .read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());

    let mut lines = output.lines();
    let ping_line = lines.next().ok_or("missing ping")?;
    let capabilities_line = lines.next().ok_or("missing capabilities")?;
    let ping: serde_json::Value = serde_json::from_str(ping_line)?;
    let capabilities: serde_json::Value = serde_json::from_str(capabilities_line)?;
    assert_eq!(ping["id"], "p1");
    assert_eq!(ping["result"]["status"], "ready");
    assert_eq!(capabilities["id"], "c1");
    assert_eq!(capabilities["result"]["backend"], "cpu");
    Ok(())
}

#[test]
fn worker_rejects_generation_without_a_real_model_decoder() -> Result<(), Box<dyn std::error::Error>>
{
    let mut child = spawn_worker()?;
    child
        .stdin
        .as_mut()
        .ok_or("worker stdin unavailable")?
        .write_all(b"{\"v\":1,\"id\":\"g1\",\"op\":\"generate\"}\n")?;
    drop(child.stdin.take());

    let mut output = String::new();
    child
        .stdout
        .take()
        .ok_or("worker stdout unavailable")?
        .read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());

    let response_line = output.lines().next().ok_or("missing response")?;
    let response: serde_json::Value = serde_json::from_str(response_line)?;
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], "unsupported_operation");
    Ok(())
}

#[test]
fn worker_rejects_oversized_frames_without_buffering_the_whole_input(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut child = spawn_worker()?;
    let mut frame = vec![b'x'; 1024 * 1024 + 1];
    frame.push(b'\n');
    child
        .stdin
        .as_mut()
        .ok_or("worker stdin unavailable")?
        .write_all(&frame)?;
    drop(child.stdin.take());

    let mut output = String::new();
    child
        .stdout
        .take()
        .ok_or("worker stdout unavailable")?
        .read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());

    let response_line = output.lines().next().ok_or("missing response")?;
    let response: serde_json::Value = serde_json::from_str(response_line)?;
    assert_eq!(response["error"]["code"], "frame_too_large");
    Ok(())
}
