import test from "node:test";
import assert from "node:assert/strict";
import { parsePositiveInteger, validFormat, validDigest, validId } from "../src/contracts.mjs";

test("accepts supported SQLite extensions", () => {
  for (const name of ["backup.db", "backup.sqlite", "backup.sqlite3"]) assert.equal(validFormat(name), "sqlite");
});
test("accepts OmniRoute JSON exports without treating them as SQLite", () => {
  assert.equal(validFormat("omniroute-export.JSON"), "json");
  assert.equal(validFormat("omniroute-export.json"), "json");
});
test("rejects unsupported and ambiguous file names", () => {
  for (const name of ["backup.sql", "backup.zip", "backup.sqlite.exe", "", null]) assert.equal(validFormat(name), null);
});
test("validates SHA-256 digests and UUID-shaped migration ids", () => {
  assert.equal(validDigest("a".repeat(64)), true);
  assert.equal(validDigest("a".repeat(63)), false);
  assert.equal(validDigest("g".repeat(64)), false);
  assert.equal(validId("123e4567-e89b-12d3-a456-426614174000"), true);
  assert.equal(validId("not-an-id"), false);
});
test("uses bounded positive integer configuration", () => {
  assert.equal(parsePositiveInteger("123", 9), 123);
  assert.equal(parsePositiveInteger("0", 9), 9);
  assert.equal(parsePositiveInteger("-1", 9), 9);
  assert.equal(parsePositiveInteger("not-a-number", 9), 9);
});
