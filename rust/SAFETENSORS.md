# Safetensors model support

OmniRoute's local inference loader reads standard Hugging Face Safetensors
containers using bounded random-access reads. The implementation currently
decodes F32, F16 and BF16 tensor payloads into host f32 storage. Other dtypes
are rejected explicitly rather than silently misinterpreted.

## Container requirements

A model is a normal Safetensors file:

- 8-byte little-endian header length.
- JSON header, padded with spaces as required by Safetensors.
- Contiguous tensor payload section.
- Each tensor descriptor supplies `dtype`, `shape` and `data_offsets`.

OmniRoute also requires the standard Safetensors `__metadata__` object to
contain a string field named `omni.config`. Its value is JSON with:

```json
{
  "architecture": "llama",
  "tokenizer_id": "byte",
  "vocab_size": 256,
  "hidden_size": 2,
  "intermediate_size": 2,
  "num_heads": 1,
  "num_key_value_heads": 1,
  "num_layers": 1,
  "max_sequence_length": 2048,
  "rope_theta": 10000.0,
  "eos_token_id": 2
}
```

The decoder currently accepts the `llama` and `omni_transformer` architecture
IDs and expects row-major tensors:

- `tok_embeddings.weight`: [vocab_size, hidden_size]
- `norm.weight`: [hidden_size]
- `output.weight`: [vocab_size, hidden_size]
- For every layer `N`: `layers.N.attention_norm.weight`,
  `layers.N.attention.wq.weight`, `wk.weight`, `wv.weight`,
  `wo.weight`, `layers.N.ffn_norm.weight`,
  `layers.N.feed_forward.w1.weight`, `w2.weight`, and `w3.weight`.

The query and output attention projections are [hidden_size, hidden_size]. Key
and value projections are [num_key_value_heads * head_dim, hidden_size], where
`head_dim = hidden_size / num_heads`; omitted or zero `num_key_value_heads`
retains dense multi-head attention for legacy `omni.config` files. Each query
head attends to its corresponding shared key/value head group. Feed-forward
`w1`/`w3` are [intermediate_size, hidden_size], and `w2` is
[hidden_size, intermediate_size]. All tensors are checked against their
expected element counts before decoder construction.

## Memory and security bounds

`ModelLoadLimits` caps the total file size, tensor count and aggregate tensor
elements. The header is capped at 1 MiB. Tensor payloads are read in aligned
chunks no larger than 1 MiB; the loader does not read the complete model file
into one temporary allocation. Tensor offsets, element products, byte lengths,
overlap, file bounds and non-finite values are validated.

The small fixture source at
`crates/omni-inference/tests/fixtures/tiny-transformer.omni.json` is
redistributable test data. The committed
`tiny-transformer.safetensors` is the actual binary fixture used for
format-level smoke tests. It contains synthetic weights, not downloaded model
weights.

## Tokenizers and dispatch

The model config's `tokenizer_id` is resolved through `TokenizerRegistry`.
The built-in `byte` tokenizer exists for fixtures and smoke tests; production
BPE/SentencePiece tokenizers must be registered explicitly. The
`ArchitectureRegistry` dispatches by the config's architecture ID and permits
additional decoder factories to be registered by integrations.

## Current limitations

This is a functional F32/F16/BF16 Safetensors path for the implemented
Llama-style decoder, not a claim of broad Hugging Face checkpoint parity.
Quantized Safetensors dtypes, RoPE scaling variants and model-specific
architectural variants remain unsupported and must fail closed. Tied
embeddings are supported for unsharded checkpoints only when config.json
explicitly sets tie_word_embeddings=true.


## Standard Hugging Face Llama checkpoints

The loader also accepts an ordinary metadata-free Hugging Face
LlamaForCausalLM Safetensors file when a sibling config.json is present.
Common Transformers names are mapped to the internal Llama decoder names,
including embeddings, attention projections, layer norms, MLP projections,
and lm_head. When lm_head is omitted and config.json sets tie_word_embeddings=true, the
output projection aliases the embedding matrix under the configured tensor
memory budget. A missing lm_head without that explicit setting is rejected.

Build the worker with the optional hf-tokenizers feature to load a sibling
tokenizer.json using the Hugging Face tokenizers library. The worker confines
that file to the checkpoint directory and caps it at 32 MiB. The byte tokenizer
remains intended only for synthetic fixtures.

Current compatibility is intentionally bounded:
- Standard Hugging Face sharded checkpoints using
  model.safetensors.index.json are supported. The index is capped at 1 MiB,
  shard count at 64, and aggregate bytes/tensors/elements are bounded by
  ModelLoadLimits. Shard paths are canonicalized and confined to the
  checkpoint directory; traversal and symlink escapes are rejected.
- Tied-embedding aliases are currently rejected for sharded checkpoints.
- Llama multi-head attention and grouped-query attention are supported when
`num_key_value_heads` is positive, no greater than `num_attention_heads`, and
divides it evenly.
- F32, F16 and BF16 tensors only.
- Llama architecture and standard Transformers parameter names listed above; unmapped
  checkpoint tensors are rejected instead of silently ignored.
- RoPE scaling variants, quantized weights, adapters, biased projections,
  non-SiLU activations and non-Llama architectures are not claimed as supported.

The optional CUDA workflow requires a self-hosted runner labelled
linux/x64/cuda and is manually dispatched. It fails if NVIDIA hardware or the
explicit CUDA backend is unavailable, runs mandatory CPU-vs-CUDA numerical
parity, and executes the cached projection benchmark. The benchmark reports
only its measured projection workload; it is not an end-to-end generation
throughput claim.
