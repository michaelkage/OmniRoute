use omni_inference::{
    resolve_backend, BackendKind, CpuBackend, DeviceRequest, ExecutionBackend, Tensor,
};

#[test]
fn cpu_backend_exposes_low_bit_capability() {
    let capabilities = CpuBackend.capabilities();
    assert_eq!(capabilities.kind, BackendKind::Cpu);
    assert!(capabilities.supports_i4);
    assert!(capabilities.supports_streaming);
}

#[test]
fn tensor_rejects_shape_mismatch() {
    assert!(Tensor::new(vec![2, 2], vec![1.0, 2.0, 3.0]).is_err());
}

#[test]
fn unsupported_hardware_is_reported_not_silently_faked() {
    assert!(resolve_backend(DeviceRequest::Cuda).is_err());
    assert!(resolve_backend(DeviceRequest::Metal).is_err());
    assert!(resolve_backend(DeviceRequest::Vulkan).is_err());
}

#[test]
fn cpu_backend_executes_batched_packed_linear() -> Result<(), Box<dyn std::error::Error>> {
    use omni_quant::quantize_i4;
    let input = Tensor::new(vec![2, 2], vec![1.0, 0.0, 0.0, 1.0])?;
    let weights = quantize_i4(&[1.0, 0.0, 0.0, 1.0])?;
    let output = CpuBackend.forward(&input, &weights)?;
    assert_eq!(output.shape, vec![2, 2]);
    assert!(output.values[0] > 0.9);
    assert!(output.values[1].abs() < 0.01);
    assert!(output.values[2].abs() < 0.01);
    assert!(output.values[3] > 0.9);
    Ok(())
}

#[test]
fn dense_cpu_matmul_executes_matrix_products() -> Result<(), Box<dyn std::error::Error>> {
    let lhs = Tensor::new(vec![2, 2], vec![1.0, 2.0, 3.0, 4.0])?;
    let rhs = Tensor::new(vec![2, 2], vec![5.0, 6.0, 7.0, 8.0])?;
    let result = lhs.matmul(&rhs)?;
    assert_eq!(result.shape, vec![2, 2]);
    assert_eq!(result.values, vec![19.0, 22.0, 43.0, 50.0]);
    Ok(())
}

#[test]
fn cpu_packed_linear_rejects_unsupported_nonzero_zero_point(
) -> Result<(), Box<dyn std::error::Error>> {
    use omni_quant::PackedTensor;

    let input = Tensor::new(vec![1], vec![1.0])?;
    let weights = PackedTensor {
        data: vec![0x07],
        elements: 1,
        scale: 1.0,
        zero_point: 1,
    };
    assert!(CpuBackend.forward(&input, &weights).is_err());
    Ok(())
}
