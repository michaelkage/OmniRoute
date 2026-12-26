# OmniRoute Rust systems layer

This workspace is an optional systems runtime alongside OmniRoute's existing TypeScript/Node.js gateway. It does not replace the current provider pipeline or change existing public API contracts.

## Crate map

- `omni-quant`: packed low-bit formats, calibration and integer dot products.
- `omni-inference`: Safetensors loading, tokenizer registry, architecture dispatch, a Llama-style CPU transformer decoder, bounded KV-cache integration, autoregressive generation and optional Candle GPU projections.
- `omni-memory`: tier-aware KV/weight block residency, eviction policy and deterministic counters.
- `omni-gateway`: provider health/capacity selection, prompt-prefix cache and bounded micro-batching primitives.
- `omni-cli`: single-binary worker with versioned JSONL streaming and cancellation.

## Dependency and feature policy

The default build keeps the CPU reference path and model parser small. Safetensors parsing uses bounded file reads; Serde is used for the standard metadata header. Optional accelerator dependencies are not enabled by default:

- `--features cuda`: Candle CUDA device backend.
- `--features metal`: Candle Metal device backend.
- `vulkan`: reserved; no Vulkan adapter is currently implemented.

The GPU adapter currently uploads f32 projections and uses device matmul. Packed INT4 inputs are dequantized before upload; the adapter does not claim native low-bit GPU kernels. CPU remains the portable correctness reference.

## Build and test

From this directory:

```sh
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p omni-local --release --no-default-features
```

GPU features must be built on a host with the matching SDK/toolchain and a compatible driver. Do not enable all accelerator features on a generic Linux CI runner and assume the host has CUDA or Metal installed.

## Safetensors and bounded tensor loading

The loader reads standard Hugging Face Safetensors files. OmniRoute-native
checkpoints carry config JSON in the header's `__metadata__.omni.config`
field; standard Hugging Face Llama checkpoints use a sibling `config.json`.
Sharded Hugging Face checkpoints are resolved through
`model.safetensors.index.json`. See [SAFETENSORS.md](SAFETENSORS.md) for
tensor names and dimensions. F32, F16 and BF16 payloads are converted to f32;
unsupported dtypes fail closed.

The parser validates header size, tensor count, aggregate element count, shape
products, dtype byte widths, data offsets, overlap and file bounds. It reads
each tensor in aligned chunks capped at 1 MiB and never copies the complete
checkpoint into a temporary buffer. The default model-file limit is 2 GiB;
deployments should configure a lower limit appropriate to their memory budget.

The committed tiny Safetensors fixture is synthetic, redistributable test data.
It is not a downloaded checkpoint and is not evidence of compatibility with
arbitrary third-party models.

## Tokenizers and architecture dispatch

Model metadata declares `tokenizer_id`. `TokenizerRegistry` resolves that
identifier explicitly; the built-in byte tokenizer is intended for fixtures
and smoke tests. The optional `hf-tokenizers` feature loads a sibling
Hugging Face `tokenizer.json` for supported Llama checkpoints. Other BPE or
SentencePiece formats must be registered by an integration.

`ArchitectureRegistry` dispatches `llama` and `omni_transformer` to the
current decoder. Additional architecture factories can be registered. The
implemented decoder includes token embeddings, RMSNorm, multi-head and grouped-query causal
attention, RoPE, SwiGLU feed-forward layers, residual paths, output projection,
and a byte-budgeted per-layer KV cache.

This is a deliberately bounded first architecture implementation, not broad
Llama checkpoint parity. Standard Hugging Face unsharded and indexed sharded
Safetensors checkpoints are supported within the bounds documented in
`SAFETENSORS.md`. Quantized weights, RoPE scaling variants and
architecture-specific variants remain unsupported.

## Generation and worker protocol

The autoregressive generator performs deterministic greedy token selection,
honors EOS and maximum context length, and checks cancellation before model
steps and event delivery. A bounded synchronous event channel applies
backpressure.

The worker accepts one JSON object per line, with protocol version 1:

- `ping` and `capabilities`
- `generate`: requires `model_path` (Safetensors), `prompt`, optional
  `max_tokens` (1–4096) and `backend` (`auto`, `cpu`, `cuda`, `metal`).
- `cancel`: requires `target_id`, the active generation request ID.

Generation emits `token` frames followed by `done`, or a terminal
`cancelled`/`error` frame. The reader and generation tasks are independent,
so a cancel request can be received while inference is running. Input and
output frames are bounded to 1 MiB and the event queue is bounded.

The public TypeScript chat-completions route is not switched to this worker.
See [TRANSPORT.md](TRANSPORT.md) for the sidecar boundary.

## Validation gates

The Rust CI workflow runs formatting, workspace tests, Clippy and a minimal
release binary build on portable CPU runners. GPU feature builds require
matching accelerator runners. Do not route production traffic to the worker
until CI is green, the supported model fixture passes end-to-end, and memory
and throughput are measured on representative hardware.
