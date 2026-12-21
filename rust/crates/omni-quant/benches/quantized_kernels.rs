use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use omni_quant::{dequantize_i4, dot_i4, quantize_i4};

fn quantized_dot_benchmarks(c: &mut Criterion) {
    let mut group = c.benchmark_group("packed_int4_dot");
    for elements in [4_096_usize, 65_536] {
        let weights: Vec<f32> = (0..elements)
            .map(|index| ((index % 31) as f32 - 15.0) / 15.0)
            .collect();
        let activations: Vec<f32> = (0..elements)
            .map(|index| ((index % 17) as f32 - 8.0) / 8.0)
            .collect();
        let packed = match quantize_i4(&weights) {
            Ok(packed) => packed,
            Err(error) => panic!("benchmark fixture quantization failed: {error}"),
        };
        let unpacked = match dequantize_i4(&packed) {
            Ok(unpacked) => unpacked,
            Err(error) => panic!("benchmark fixture dequantization failed: {error}"),
        };
        let dense_reference = || {
            let lhs = black_box(&unpacked);
            let rhs = black_box(&activations);
            lhs.iter()
                .zip(rhs.iter())
                .map(|(weight, activation)| weight * activation)
                .sum::<f32>()
        };

        group.throughput(Throughput::Elements(elements as u64));
        group.bench_with_input(
            BenchmarkId::new("packed_direct", elements),
            &elements,
            |b, _| b.iter(|| dot_i4(black_box(&packed), black_box(&activations))),
        );
        group.bench_with_input(
            BenchmarkId::new("dense_reference", elements),
            &elements,
            |b, _| b.iter(|| black_box(dense_reference())),
        );
        group.bench_with_input(
            BenchmarkId::new("dequantize", elements),
            &elements,
            |b, _| b.iter(|| dequantize_i4(black_box(&packed))),
        );

        let dense_bytes = elements.saturating_mul(std::mem::size_of::<f32>());
        let packed_bytes = packed.storage_bytes();
        eprintln!(
            "INT4 memory: {elements} elements: packed={packed_bytes} bytes, dense={dense_bytes} bytes ({:.2}% of dense)",
            packed_bytes as f64 * 100.0 / dense_bytes as f64
        );
    }
    group.finish();
}

criterion_group!(benches, quantized_dot_benchmarks);
criterion_main!(benches);
