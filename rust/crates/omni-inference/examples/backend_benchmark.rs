use omni_inference::{resolve_execution_backend, CpuBackend, DeviceRequest, ExecutionBackend};
use std::hint::black_box;
use std::time::{Duration, Instant};

const FEATURES: usize = 1024;
const WARMUP: usize = 5;
const SAMPLES: usize = 25;

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn measure(
    backend: &dyn ExecutionBackend,
    input: &[f32],
    weights: &[f32],
) -> Result<Duration, Box<dyn std::error::Error>> {
    for _ in 0..WARMUP {
        black_box(backend.linear_f32(input, weights, FEATURES, FEATURES)?);
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        black_box(backend.linear_f32(input, weights, FEATURES, FEATURES)?);
        samples.push(start.elapsed());
    }
    Ok(median(samples))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Vec<f32> = (0..FEATURES)
        .map(|index| ((index as f32) * 0.013).sin())
        .collect();
    let weights: Vec<f32> = (0..FEATURES * FEATURES)
        .map(|index| ((index as f32) * 0.0007).cos() * 0.01)
        .collect();

    let cpu = CpuBackend;
    let gpu = resolve_execution_backend(DeviceRequest::Cuda)?;
    if !matches!(gpu.capabilities().kind, omni_inference::BackendKind::Cuda) {
        return Err("explicit CUDA request did not produce a CUDA backend".into());
    }

    let cpu_median = measure(&cpu, &input, &weights)?;
    let gpu_median = measure(gpu.as_ref(), &input, &weights)?;
    let (cache_hits, cache_uploads, cache_bytes) = gpu
        .weight_cache_stats()
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    println!("projection_shape=[1,{FEATURES}]x[{FEATURES},{FEATURES}]");
    println!("samples={SAMPLES} warmup={WARMUP} cache=enabled");
    println!("cpu_median_us={}", cpu_median.as_micros());
    println!("cuda_median_us={}", gpu_median.as_micros());
    println!("cuda_weight_cache_hits={cache_hits}");
    println!("cuda_weight_cache_uploads={cache_uploads}");
    println!("cuda_weight_cache_accounted_bytes={cache_bytes}");
    if cache_uploads != 1 || cache_hits < (WARMUP + SAMPLES - 1) as u64 {
        return Err(std::io::Error::other("persistent CUDA weight cache did not hit on repeated projections").into());
    }
    println!(
        "cuda_over_cpu={:.3}x",
        cpu_median.as_secs_f64() / gpu_median.as_secs_f64()
    );
    println!("scope=single_dense_projection_including_activation_upload_and_result_download");
    Ok(())
}
