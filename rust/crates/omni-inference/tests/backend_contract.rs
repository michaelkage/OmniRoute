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
