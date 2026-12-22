import assert from "node:assert/strict";
import test from "node:test";
import { RustWorkerClient, RustWorkerError } from "../../../src/lib/local-runtime/rustWorkerClient.ts";

const fakeWorker = `
const readline = require("node:readline");
const input = readline.createInterface({ input: process.stdin });
const active = new Set();
input.on("line", (line) => {
  const request = JSON.parse(line);
  let response;
  if (request.op === "ping") {
    response = { v: 1, id: request.id, type: "result", ok: true, result: { status: "ready" } };
  } else if (request.op === "capabilities") {
    response = { v: 1, id: request.id, type: "result", ok: true, result: {
      backend: process.env.OMNI_MODEL_DIR || process.env.API_KEY || "cpu", supports_i4: true, supports_streaming: true,
      operations: ["ping", "capabilities", "cancel", "generate"]
    } };
  } else if (request.op === "cancel") {
    const cancelled = active.delete(request.target_id);
    if (cancelled) {
      process.stdout.write(JSON.stringify({
        v: 1, id: request.target_id, type: "cancelled", ok: false,
        error: { code: "generation_cancelled", message: "cancelled" }
      }) + "\\n");
    }
    response = { v: 1, id: request.id, type: "result", ok: true, result: {
      target_id: request.target_id, cancelled
    } };
  } else if (request.op === "generate") {
    active.add(request.id);
    process.stdout.write(JSON.stringify({
      v: 1, id: request.id, type: "token", ok: true, token_id: 65, text: "A"
    }) + "\\n");
    setTimeout(() => {
      if (active.delete(request.id)) {
        process.stdout.write(JSON.stringify({ v: 1, id: request.id, type: "done", ok: true }) + "\\n");
      }
    }, 100);
    response = undefined;
  } else {
    response = { v: 1, id: request.id, type: "error", ok: false,
      error: { code: "unsupported_operation", message: "unsupported" } };
  }
  if (response) process.stdout.write(JSON.stringify(response) + "\\n");
});
`;

test("starts worker only after ping and capability handshake", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
    startupTimeoutMs: 2_000,
  });

  try {
    const capabilities = await client.start();
    assert.equal(capabilities.backend, "cpu");
    assert.equal(capabilities.supports_i4, true);
    assert.equal(capabilities.supports_streaming, true);
    assert.deepEqual(capabilities.operations, ["ping", "capabilities", "cancel", "generate"]);
    assert.equal(client.isRunning, true);
  } finally {
    client.stop();
  }
});

test("does not forward API credentials into the worker environment", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
    env: { PATH: process.env.PATH, API_KEY: "must-not-be-inherited" },
  });

  try {
    const capabilities = await client.start();
    assert.equal(capabilities.backend, "cpu");
  } finally {
    client.stop();
  }
});

test("checks advertised operations and validates cancellation arguments", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
  });

  try {
    await client.start();
    assert.equal(client.capabilities?.operations.includes("generate"), true);
    await assert.rejects(client.request("cancel"), /target_id/);

    const response = await client.request("cancel", { target_id: "generation-1" });
    assert.equal(response.ok, true);
    assert.equal(response.result?.target_id, "generation-1");
  } finally {
    client.stop();
  }
});

test("rejects invalid process limits before spawning", () => {
  assert.throws(
    () => new RustWorkerClient({ executable: process.execPath, maxInflight: 65 }),
    /integer between 1 and 64/,
  );
  assert.throws(
    () => new RustWorkerClient({ executable: process.execPath, requestTimeoutMs: 0 }),
    /integer between 1 and 120000/,
  );
});

test("does not permit restarting a stopped worker instance", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
  });
  await client.start();
  client.stop();
  await assert.rejects(
    client.start(),
    (error: unknown) => error instanceof RustWorkerError && error.code === "worker_not_restartable",
  );
});


test("kills a worker after a request timeout instead of reusing uncertain state", async () => {
  const slowWorker = fakeWorker.replace(
    '  } else if (request.op === "cancel") {',
    '  } else if (request.op === "cancel") {\n    return;',
  );
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", slowWorker],
    requestTimeoutMs: 2_000,
  });

  try {
    await client.start();
    await assert.rejects(
      client.request("cancel", { target_id: "slow-generation" }, 100),
      (error: unknown) => error instanceof RustWorkerError && error.code === "worker_timeout",
    );
    await assert.rejects(
      client.request("cancel", { target_id: "must-not-run" }),
      (error: unknown) => error instanceof RustWorkerError && error.code === "worker_not_ready",
    );
  } finally {
    client.stop();
  }
});

test("fails closed when the worker emits an uncorrelated response id", async () => {
  const badWorker = fakeWorker.replace(
    'id: request.id, type: "result"',
    'id: "not-the-request-id", type: "result"',
  );
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", badWorker],
    startupTimeoutMs: 2_000,
  });

  await assert.rejects(
    client.start(),
    (error: unknown) => error instanceof RustWorkerError && error.code === "worker_protocol_error",
  );
});


test("streams token events and resolves only after the terminal frame", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
  });
  try {
    await client.start();
    const tokens: number[] = [];
    const generation = client.generate(
      { model_path: "tiny.safetensors", prompt: "A" },
      (event) => tokens.push(event.token_id),
    );
    assert.match(generation.requestId, /^node-/);
    const terminal = await generation.completion;
    assert.deepEqual(tokens, [65]);
    assert.equal(terminal.type, "done");
  } finally {
    client.stop();
  }
});


test("cancels an active streamed generation by its correlated request ID", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
  });
  try {
    await client.start();
    const generation = client.generate({ model_path: "tiny.safetensors", prompt: "A" }, () => {});
    const cancellation = await client.cancelGeneration(generation.requestId);
    assert.equal(cancellation.type, "result");
    if (cancellation.type === "result") assert.equal(cancellation.result.cancelled, true);
    const terminal = await generation.completion;
    assert.equal(terminal.type, "cancelled");
  } finally {
    client.stop();
  }
});


test("maps the configured model directory into the worker allowlist", async () => {
  const client = new RustWorkerClient({
    executable: process.execPath,
    args: ["-e", fakeWorker],
    env: { PATH: process.env.PATH, OMNIROUTE_RUST_MODEL_DIR: "/opt/omni-models" },
  });
  try {
    const capabilities = await client.start();
    assert.equal(capabilities.backend, "/opt/omni-models");
  } finally {
    client.stop();
  }
});
