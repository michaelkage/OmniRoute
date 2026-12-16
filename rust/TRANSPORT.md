# Node.js to Rust local-runtime transport, protocol v1

## Compatibility invariant

The existing Next.js /api/v1/chat/completions route remains authoritative and unchanged. Rust is an optional local sidecar. Until the sidecar is explicitly enabled and a requested model has a registered model format, tokenizer and transformer decoder, requests continue through the existing TypeScript/provider pipeline.

## Transport

- Launch the pinned omni-local executable as a child process with the worker argument.
- stdin and stdout carry UTF-8 JSON Lines: exactly one JSON object per line.
- stdout is protocol-only. stderr is diagnostics only.
- Maximum frame size is 1 MiB, measured in UTF-8 bytes. Reject oversized and unterminated frames.
- Every request uses v=1 and a unique non-empty id. Responses echo the id.
- `RustWorkerClient` (`src/lib/local-runtime/rustWorkerClient.ts`) owns one child process, performs ping and capabilities handshakes before marking it ready, correlates responses by request id, rejects unknown response IDs and incomplete frames, enforces request deadlines and an inflight ceiling, and retains only a bounded stderr tail.
- The child receives an explicit environment allowlist (runtime paths, locale and Rust/OmniRoute runtime settings); API keys, cookies, provider credentials, session secrets and `NODE_OPTIONS` are not inherited.
- A timed-out request terminates the worker because the current JSONL worker processes requests serially and its execution state is no longer safe to reuse. The client instance is intentionally single-use; a host that needs restart/backoff must construct a fresh instance and apply its own restart budget.
- The client instance is not restartable. Process restart/backoff orchestration is a separate host responsibility and is not implemented here.
- A disconnected client sends cancel with target_id. The generator API checks its CancellationToken between model steps and before token delivery. The current worker has no active generate operation, so cancel reports state=idle rather than claiming to have stopped inference.
- Do not send API keys, cookies, provider credentials or session secrets in request frames.
- Do not bind a TCP port by default. Prefer private child-process pipes.

## Supported control frames

~~~json
{"v":1,"id":"req-123","op":"ping"}
{"v":1,"id":"req-124","op":"capabilities"}
{"v":1,"id":"req-125","op":"cancel","target_id":"req-124"}
~~~

The first worker milestone implements ping, capabilities and an idle-state cancel acknowledgement. Cancellation is implemented in the in-process generator API; the worker will bind request IDs to cancellation tokens when generation is wired in. The generate operation is deliberately reserved and returns unsupported_operation until a concrete model format, tokenizer and transformer decoder are registered. It must never fabricate tokens or claim a model is loaded.

## Responses

~~~json
{"v":1,"id":"req-123","type":"result","ok":true,"result":{"status":"ready"}}
{"v":1,"id":"req-125","type":"result","ok":true,"result":{"target_id":"req-124","cancelled":false,"state":"idle"}}
{"v":1,"id":"req-999","type":"error","ok":false,"error":{"code":"unsupported_operation","message":"operation is not available"}}
~~~

For future generation, emit zero or more event frames (token and metrics) followed by exactly one terminal result or error frame. Cancellation is idempotent. Backpressure is mandatory; never accumulate unbounded output or request queues.

## Security and rollout

Use an unprivileged process, restrictive model-path allowlists, per-request resource limits and a dedicated model directory. The worker must not open arbitrary request-supplied filesystem paths. Enablement is explicit with OMNIROUTE_RUST_RUNTIME=1. Invalid or absent configuration falls back to the current provider path. No production traffic is routed to this worker until fixture-model integration tests, cancellation tests and memory-pressure tests pass.
