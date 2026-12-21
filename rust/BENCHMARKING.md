# Rust runtime benchmarks

The workspace uses Criterion for repeatable kernel measurements. The initial suite
isolates the packed INT4 dot product from dequantization and compares it with a
dense f32 reference over identical deterministic inputs.

## Run

From the repository root:

```sh
cargo bench --manifest-path rust/Cargo.toml -p omni-quant --bench quantized_kernels
```

Criterion writes statistical reports under `rust/target/criterion` (the exact
target directory can be changed with Cargo's `CARGO_TARGET_DIR` environment
variable). Run on an otherwise idle machine, use the same Rust toolchain and
CPU power profile for baseline and candidate revisions, and retain Criterion's
confidence intervals rather than comparing one-off timings.

## Measurements

The `packed_int4_dot` group measures:

- `packed_direct`: `dot_i4` operating on the packed nibble buffer.
- `dense_reference`: dot product against a once-dequantized f32 vector.
- `dequantize`: conversion of the packed representation into f32 values.

Cases contain 4,096 and 65,536 values. The benchmark also prints the storage
footprint of the packed INT4 tensor and the equivalent f32 vector. INT4 payload
storage is approximately 1 byte per two weights, versus 4 bytes per f32 weight;
this excludes allocator metadata and any scale/descriptor metadata.

## Interpretation and gates

The dense reference is intentionally pre-dequantized: it measures arithmetic
alone, not the combined cost of unpacking and arithmetic. The direct packed
kernel includes its input validation and unpacking cost. Use the results to
decide whether to add a validated fast-path API, SIMD kernels, or block-level
scaling; do not claim a speedup unless the measured confidence intervals
support it.

Before accepting an optimization:

1. Run the full workspace test suite and Clippy with all features.
2. Verify numerical error against the f32 reference on representative and
   adversarial inputs (including odd lengths and extreme finite values).
3. Compare peak resident memory as well as payload bytes.
4. Record CPU model, operating system, Rust version, feature flags and commit
   SHA alongside the benchmark report.

The release profile enables `opt-level = 3`, fat LTO, one codegen unit,
symbol stripping and abort-on-panic. Criterion's benchmark profile remains
controlled by Cargo; do not infer production throughput from debug tests.
