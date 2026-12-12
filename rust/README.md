# OmniRoute Rust systems layer

This workspace is an optional systems runtime alongside OmniRoute's existing TypeScript/Node.js gateway. It does not replace the current provider pipeline or change existing API contracts.

## Crate map

- `omni-quant`: packed low-bit formats, calibration and integer dot products. No runtime or accelerator dependency.
- `omni-inference`: bounded model-file loading, tokenizer/forward-pass traits, CPU reference backend and cancellable sink-based generation hooks. Accelerator features are opt-in.
- `omni-memory`: tier-aware KV/weight block residency, eviction policy and deterministic counters.
- `omni-gateway`: provider health/capacity selection, prompt-prefix cache and bounded micro-batching primitives.
- `omni-cli`: optional single-binary entry point that composes the libraries.

## Dependency policy

The libraries use the Rust standard library by default. Hardware integrations must be feature-gated and isolated behind backend traits. No CUDA, Metal, Vulkan, ONNX, Candle, Burn, or other heavyweight ML framework is enabled by default. The initial CPU implementation is a reference backend, not a claim of production-grade transformer kernels.

## Build and test

From this directory:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p omni-local --release
```

Use `--no-default-features` for minimal builds. Accelerator feature names are reserved for separately implemented driver adapters; enabling a feature does not silently pretend a driver exists.

## Runtime safety contracts

- Model files loaded into memory are capped at 2 GiB by the default loader. Use `BoundedFileModelLoader::new(limit_bytes)` to set a deployment-specific budget. The read is capped at limit + 1 to catch files that grow after metadata inspection.
- Generation can write directly to an `EventSink`, check a cloneable cancellation token between execution and delivery steps, and propagate closed-output errors. A bounded synchronous channel adapter can apply backpressure without adding an async runtime. The compatibility `generate` method still collects into a `Vec`; request-serving integrations should use `generate_to_sink`.
- Memory block IDs are immutable while resident. Remove a block before inserting a replacement; duplicate inserts return an explicit error rather than silently evicting the existing value.
- Disk spills write to a unique temporary path, sync the file, and rename it into place. Prefetch removes the disk source before changing the resident entry, so an unlink failure does not orphan the only copy.
- Prefix-cache keys are exact prefix bytes, not caller-supplied 64-bit hashes. Both key and value bytes count against the configured cache budget, avoiding hash-collision response mix-ups and unbounded key storage.

## Phases

1. Quantization primitives and inference/backend contracts.
2. Tiered memory manager with bounded paging and telemetry.
3. Gateway routing, cache and batch primitives.
4. CLI composition, Node integration contract, benchmarks and hardware-specific adapters.

The initial implementation intentionally does not add a second HTTP API until the request/stream contract has been tested against OmniRoute's existing OpenAI-compatible `/v1/chat/completions` route.
