use omni_inference::{
    FileModelLoader, GenerationConfig, GenerationEvent, GreedyReferenceGenerator,
    ModelLoader, CpuBackend, ExecutionBackend, Tensor, TokenGenerator,
};
use omni_quant::quantize_i4;
use std::path::PathBuf;

#[test]
fn file_loader_reads_model_bytes_from_disk() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::temp_dir().join(format!("omni-model-{}.bin", std::process::id()));
    std::fs::write(&path, [1_u8, 2, 3, 4])?;
    let model = FileModelLoader.load(&PathBuf::from(&path))?;
    assert_eq!(model.bytes, vec![1, 2, 3, 4]);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn generation_hook_emits_token_then_finish() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![1.0, 0.5])?;
    let weights = quantize_i4(&[0.5, 1.0])?;
    let events = GreedyReferenceGenerator.generate(
        &CpuBackend, &input, &weights, GenerationConfig { max_tokens: 8, temperature: 0.0 },
    )?;
    assert!(matches!(events.as_slice(), [GenerationEvent::Token(_), GenerationEvent::Finished]));
    Ok(())
}

#[test]
fn cpu_backend_forward_executes_packed_dot() -> Result<(), Box<dyn std::error::Error>> {
    let input = Tensor::new(vec![2], vec![2.0, 3.0])?;
    let weights = quantize_i4(&[1.0, 1.0])?;
    let output = CpuBackend.forward(&input, &weights)?;
    assert_eq!(output.shape, vec![1]);
    assert!(output.values[0].is_finite());
    Ok(())
}
