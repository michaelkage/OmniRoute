use omni_inference::{FileModelReader, TensorDescriptor};
use std::path::PathBuf;

fn temp_model_path() -> PathBuf {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "omni-tensor-cpu-{}-{timestamp}.bin",
        std::process::id()
    ))
}

#[test]
fn bounded_file_tensor_loading_feeds_cpu_matrix_execution()
-> Result<(), Box<dyn std::error::Error>> {
    let path = temp_model_path();
    let mut bytes = Vec::new();
    // Row-major 2x2 identity weight matrix followed by a 2x2 input matrix.
    for value in [1.0_f32, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(&path, bytes)?;

    let mut reader = FileModelReader::open(&path, 1024, 8)?;
    let weights = reader.load_tensor(
        &TensorDescriptor {
            name: "identity.weight".into(),
            shape: vec![2, 2],
            offset: 0,
        },
        8,
    )?;
    let input = reader.load_tensor(
        &TensorDescriptor {
            name: "fixture.input".into(),
            shape: vec![2, 2],
            offset: 16,
        },
        4,
    )?;
    let output = input.matmul(&weights)?;

    assert_eq!(output.shape, vec![2, 2]);
    assert_eq!(output.values, vec![2.0, 3.0, 4.0, 5.0]);
    std::fs::remove_file(path)?;
    Ok(())
}
