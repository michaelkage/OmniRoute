use omni_inference::{FileModelReader, InferenceError};
use std::path::PathBuf;

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "omni-{label}-{}-{}.bin",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ))
}

#[test]
fn file_model_reader_reads_bounded_ranges_without_loading_entire_file(
) -> Result<(), Box<dyn std::error::Error>> {
    let path = temp_path("range-reader");
    std::fs::write(&path, b"0123456789")?;
    let mut reader = FileModelReader::open(&path, 10, 4)?;
    assert_eq!(reader.len(), 10);
    assert!(!reader.is_empty());
    assert_eq!(reader.path(), path.as_path());
    assert_eq!(reader.read_range(3, 4)?, b"3456");
    assert_eq!(reader.read_range(0, 0)?, b"");
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn file_model_reader_rejects_ranges_over_per_read_budget() -> Result<(), Box<dyn std::error::Error>>
{
    let path = temp_path("range-budget");
    std::fs::write(&path, b"0123456789")?;
    let mut reader = FileModelReader::open(&path, 10, 3)?;
    let result = reader.read_range(0, 4);
    assert!(matches!(result, Err(InferenceError::InvalidModel(_))));
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn file_model_reader_rejects_out_of_bounds_ranges() -> Result<(), Box<dyn std::error::Error>> {
    let path = temp_path("range-bounds");
    std::fs::write(&path, b"0123456789")?;
    let mut reader = FileModelReader::open(&path, 10, 4)?;
    let result = reader.read_range(8, 4);
    assert!(matches!(result, Err(InferenceError::InvalidModel(_))));
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn file_model_reader_rejects_model_larger_than_budget() -> Result<(), Box<dyn std::error::Error>> {
    let path = temp_path("range-model-budget");
    std::fs::write(&path, b"0123456789")?;
    let result = FileModelReader::open(&path, 9, 4);
    assert!(matches!(
        result,
        Err(InferenceError::ModelTooLarge {
            limit: 9,
            actual: 10
        })
    ));
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn file_model_reader_loads_little_endian_f32_tensor_in_bounded_chunks(
) -> Result<(), Box<dyn std::error::Error>> {
    let path = temp_path("f32-tensor");
    let mut bytes = Vec::new();
    for value in [1.25_f32, -2.5, 3.0, 4.5] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(&path, bytes)?;
    let mut reader = FileModelReader::open(&path, 64, 8)?;
    let tensor = reader.read_f32_tensor(0, vec![2, 2], 4)?;
    assert_eq!(tensor.shape, vec![2, 2]);
    assert_eq!(tensor.values, vec![1.25, -2.5, 3.0, 4.5]);
    std::fs::remove_file(path)?;
    Ok(())
}
