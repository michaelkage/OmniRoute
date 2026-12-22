# Node.js to Rust local-runtime transport, protocol v1

## Compatibility invariant

The existing Next.js `/api/v1/chat/completions` route remains authoritative
and unchanged. Rust is an optional local sidecar. The public route is not
automatically switched to Rust by these changes.

## Transport and process boundary

- Launch the pinned `omni-local` executable with the `worker` argument.
- stdin and stdout carry UTF-8 JSON Lines: exactly one JSON object per line.
- stdout is protocol-only. stderr is diagnostics only.
- Maximum request and response frame size is 1 MiB.
- Every request uses `v=1` and a unique non-empty `id`; responses echo it.
- The Rust worker has a bounded 32-frame request queue and a bounded 64-frame
  generation-event queue. The Node client retains a bounded stderr tail and
  caps inflight requests.
- The TypeScript client filters inherited environment variables. The model
  directory is passed as `OMNI_MODEL_DIR`; credentials and session secrets are
  not inherited.
- Model paths in requests must be relative to `OMNI_MODEL_DIR`. The worker
  canonicalizes both root and target, rejects absolute paths and traversal,
  and rejects symlinks resolving outside the configured directory.
- Do not send API keys, cookies, provider credentials or session secrets in
  request frames. Do not bind a TCP port by default.

## Requests

```json
{"v":1,"id":"ping-1","op":"ping"}
{"v":1,"id":"caps-1","op":"capabilities"}
{"v":1,"id":"gen-1","op":"generate","model_path":"tiny.safetensors","prompt":"Hello","max_tokens":128,"backend":"cpu"}
{"v":1,"id":"cancel-1","op":"cancel","target_id":"gen-1"}
```

`generate` requires a Safetensors model in the configured model directory.
`max_tokens` is bounded to 1–4096. `backend` accepts `cpu`, `cuda` or
`metal`; accelerator selection fails closed when its feature or device is
unavailable. The current built-in tokenizer is a byte tokenizer for fixtures.
Production tokenizer implementations must be registered by the embedding
application.

## Responses and streaming

Control operations return `type=result` or `type=error`. A generation emits
zero or more token events and exactly one terminal event:

```json
{"v":1,"id":"gen-1","type":"token","ok":true,"token_id":72,"text":"H"}
{"v":1,"id":"gen-1","type":"done","ok":true}
```

Cancellation emits a terminal `type=cancelled` frame with
`error.code=generation_cancelled`. Runtime/model failures emit terminal
`type=error`. Token events do not complete the pending Node request; the
Node client keeps request correlation alive until `done`, `cancelled` or
`error`. Use `RustWorkerClient.generate()` to receive token events and
`cancelGeneration(requestId)` to cancel the corresponding generation.

The generator checks cancellation between model steps and before token
delivery. A bounded synchronous channel applies backpressure when the consumer
falls behind. A disconnected client must cancel its active generation before
stopping the child process.

## Rollout and safety

Use an unprivileged process, a dedicated model directory, per-request resource
limits and explicit feature enablement. The existing public provider pipeline
remains the fallback and is not changed by this sidecar. Do not route production
traffic to the worker until CI passes, the fixture-model generation and
cancellation tests pass, and representative memory/throughput measurements are
recorded.
