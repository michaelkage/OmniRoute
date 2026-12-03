import test from "node:test";
import assert from "node:assert/strict";
import { encryptSecret, decryptSecret, safeEqual, sha256 } from "../src/security.mjs";

const key = "a".repeat(64);

test("credential encryption round-trips and uses unique nonces", () => {
  const a = encryptSecret("render-token", key);
  const b = encryptSecret("render-token", key);
  assert.equal(decryptSecret(a, key), "render-token");
  assert.notEqual(a.iv, b.iv);
  assert.notEqual(a.ciphertext, "render-token");
});

test("credential envelopes reject tampering and wrong keys", () => {
  const envelope = encryptSecret("neon-token", key);
  assert.throws(() => decryptSecret({ ...envelope, tag: Buffer.alloc(16).toString("base64") }, key));
  assert.throws(() => decryptSecret(envelope, "b".repeat(64)));
});

test("session hashes and constant-time equality helpers are deterministic", () => {
  assert.equal(sha256("session"), sha256("session"));
  assert.ok(safeEqual("same", "same"));
  assert.ok(!safeEqual("same", "different"));
});
