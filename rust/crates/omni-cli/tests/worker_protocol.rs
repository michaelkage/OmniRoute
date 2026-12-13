use std::io::{Read, Write};
use std::process::{Command, Stdio};

#[test]
fn worker_answers_ping_and_capabilities() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_omni-local"))
        .arg("worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    {
        let input = child.stdin.as_mut().ok_or("worker stdin unavailable")?;
        input.write_all(b"{\"v\":1,\"id\":\"p1\",\"op\":\"ping\"}\n")?;
        input.write_all(b"{\"v\":1,\"id\":\"c1\",\"op\":\"capabilities\"}\n")?;
    }
    drop(child.stdin.take());
    let mut output = String::new();
    child.stdout.take().ok_or("worker stdout unavailable")?.read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());
    let mut lines = output.lines();
    let ping: serde_json::Value = serde_json::from_str(lines.next().ok_or("missing ping")?)?;
    let caps_line = lines.next().ok_or("missing capabilities")?;
    let caps: serde_json::Value = serde_json::from_str(caps_line)?;
    assert_eq!(ping["id"], "p1");
    assert_eq!(ping["result"]["status"], "ready");
    assert_eq!(caps["id"], "c1");
    assert_eq!(caps["result"]["backend"], "cpu");
    Ok(())
}

#[test]
fn worker_rejects_generation_without_a_real_model_decoder()
-> Result<(), Box<dyn std::error::Error>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_omni-local"))
        .arg("worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    child.stdin.as_mut().ok_or("worker stdin unavailable")?
        .write_all(b"{\"v\":1,\"id\":\"g1\",\"op\":\"generate\"}\n")?;
    drop(child.stdin.take());
    let mut output = String::new();
    child.stdout.take().ok_or("worker stdout unavailable")?.read_to_string(&mut output)?;
    let status = child.wait()?;
    assert!(status.success());
    let response_line = output.lines().next().ok_or("missing response")?;
    let response: serde_json::Value = serde_json::from_str(response_line)?;
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], "unsupported_operation");
    Ok(())
}
