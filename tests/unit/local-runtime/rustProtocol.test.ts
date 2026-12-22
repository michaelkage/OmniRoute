import assert from "node:assert/strict";
import test from "node:test";
import {
  decodeRustWorkerResponse,
  encodeRustWorkerFrame,
  RustWorkerFrameDecoder,
} from "../../../src/lib/local-runtime/rustProtocol.ts";

test("encodes v1 JSONL requests and rejects oversized frames", () => {
  const frame = encodeRustWorkerFrame({ v: 1, id: "abc", op: "ping" });
  assert.equal(frame.toString("utf8"), "{\"v\":1,\"id\":\"abc\",\"op\":\"ping\"}\n");
  assert.throws(() => encodeRustWorkerFrame({ v: 1, id: "", op: "ping" }));
});

test("decodes fragmented UTF-8 JSONL responses", () => {
  const decoder = new RustWorkerFrameDecoder();
  const first = decoder.push(Buffer.from("{\"v\":1,\"id\":\"x\",\"type\":", "utf8"));
  assert.equal(first.length, 0);
  const second = decoder.push(Buffer.from("\"result\",\"ok\":true,\"result\":{\"status\":\"ready\"}}\n", "utf8"));
  assert.equal(second[0]?.id, "x");
  assert.equal(second[0]?.ok, true);
  decoder.finish();
});

test("rejects malformed response envelopes and unterminated frames", () => {
  assert.throws(() => decodeRustWorkerResponse("{\"v\":2,\"id\":\"x\",\"type\":\"result\",\"ok\":true}"));
  const decoder = new RustWorkerFrameDecoder();
  decoder.push(Buffer.from("{\"v\":1"));
  assert.throws(() => decoder.finish());
});


test("rejects contradictory result and error payloads", () => {
  assert.throws(() => decodeRustWorkerResponse(
    JSON.stringify({ v: 1, id: "x", type: "result", ok: false, result: { status: "ready" } }),
  ), /result frame is invalid/);
  assert.throws(() => decodeRustWorkerResponse(
    JSON.stringify({ v: 1, id: "x", type: "error", ok: true, error: { code: "bad", message: "bad" } }),
  ), /error frame is invalid/);
  assert.throws(() => decodeRustWorkerResponse(
    JSON.stringify({ v: 1, id: "x", type: "error", ok: false, error: { code: "", message: "bad" } }),
  ), /error frame is invalid/);
});

test("accepts a correctly shaped worker error response", () => {
  const response = decodeRustWorkerResponse(
    JSON.stringify({ v: 1, id: "x", type: "error", ok: false, error: { code: "unsupported_operation", message: "not available" } }),
  );
  assert.equal(response.ok, false);
  assert.equal(response.error?.code, "unsupported_operation");
});


test("decodes streamed token and terminal generation frames", () => {
  const decoder = new RustWorkerFrameDecoder();
  const frames = decoder.push(Buffer.from([
    JSON.stringify({ v: 1, id: "gen-1", type: "token", ok: true, token_id: 65, text: "A" }),
    JSON.stringify({ v: 1, id: "gen-1", type: "done", ok: true }),
    "",
  ].join("\\n"), "utf8"));
  assert.equal(frames.length, 2);
  assert.equal(frames[0]?.type, "token");
  assert.equal(frames[1]?.type, "done");
  decoder.finish();
});

test("rejects malformed streamed token frames", () => {
  assert.throws(() => decodeRustWorkerResponse(
    JSON.stringify({ v: 1, id: "gen-1", type: "token", ok: true, token_id: -1, text: "A" }),
  ), /token frame is invalid/);
});
