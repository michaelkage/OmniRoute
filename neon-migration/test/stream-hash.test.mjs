import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { Readable } from "node:stream";
import { hashReadableBody } from "../src/stream-hash.mjs";

test("hashes a streamed object without buffering the complete payload", async () => {
  const chunks = [Buffer.from("omni"), Buffer.from("route"), Buffer.from("-migration")];
  const expected = createHash("sha256").update(Buffer.concat(chunks)).digest("hex");
  const result = await hashReadableBody(Readable.from(chunks));
  assert.deepEqual(result, { byteLength: 19, sha256: expected });
});

test("handles empty stream consistently", async () => {
  const result = await hashReadableBody(Readable.from([]));
  assert.equal(result.byteLength, 0);
  assert.equal(result.sha256, createHash("sha256").digest("hex"));
});

test("rejects non-stream response bodies", async () => {
  await assert.rejects(hashReadableBody("not a stream"), /async iterable stream/);
});
