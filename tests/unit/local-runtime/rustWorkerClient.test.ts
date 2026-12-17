import assert from "node:assert/strict";
import test from "node:test";
import { RustWorkerClient, RustWorkerError } from "../../../src/lib/local-runtime/rustWorkerClient.ts";

const fakeWorker = `
const readline = require("node:readline");
const input = readline.createInterface({ input: process.stdin });
input.on("line", (line) => {
  const request = JSON.parse(line);
  let response;
  if (request.op === "ping") {
    response = { v: 1, id: request.id, type: "result", ok: true, result: { status: "ready" } };
  } else if (request.op === "capabilities") {
    response = { v: 1, id: request.id, type: "result", ok: true, result: {
      backend: process.env.API_KEY || "cpu", supports_i4: true, supports_streaming: false,
      operations: ["ping", "capabilities", "cancel"]
    } };
  } else if (request.op === "cancel") {
    response = { v: 1, id: request.id, type: "result", ok: true, result: {
      target_id: request.target_id, cancelled: false, state: "idle"
    } };
  } else {
    response = { v: 1, id: request.id, type: "error", ok: false,
      error: { code: "unsupported_operation", message: "unsupported" } };
  }
  process.stdout.write(JSON.stringify(response) + "\\n");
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
    assert.deepEqual(capabilities.operations, ["ping", "capabilities", "cancel"]);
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
    await assert.rejects(
      client.request("generate"),
      (error: unknown) => error instanceof RustWorkerError && error.code === "unsupported_operation",
    );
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
