import test from "node:test";
import assert from "node:assert/strict";
import { parsePositiveInteger, validFormat, validDigest, validId, matchesBearerSecret, validMigrationSecret } from "../../neon-migration/src/contracts.mjs";

test("accepts supported SQLite formats", () => {
  for (const name of ["backup.db", "backup.sqlite", "backup.sqlite3"]) assert.equal(validFormat(name), "sqlite");
});
test("keeps JSON exports distinct from SQLite", () => {
  assert.equal(validFormat("omniroute-export.json"), "json");
  assert.equal(validFormat("omniroute-export.JSON"), "json");
});
test("rejects unsupported file names", () => {
  for (const name of ["backup.sql", "backup.zip", "backup.sqlite.exe", "", null]) assert.equal(validFormat(name), null);
});
test("validates SHA-256 and migration identifiers", () => {
  assert.equal(validDigest("a".repeat(64)), true);
  assert.equal(validDigest("a".repeat(63)), false);
  assert.equal(validDigest("g".repeat(64)), false);
  assert.equal(validId("123e4567-e89b-42d3-a456-426614174000"), true);
  assert.equal(validId("not-an-id"), false);
  assert.equal(validId("-".repeat(36)), false);
});
test("bounds positive integer settings", () => {
  assert.equal(parsePositiveInteger("123", 9), 123);
  assert.equal(parsePositiveInteger("0", 9), 9);
  assert.equal(parsePositiveInteger("-1", 9), 9);
  assert.equal(parsePositiveInteger("invalid", 9), 9);
});

test("accepts only the configured high-entropy single-owner bearer secret", () => {
  const secret = "a".repeat(64);
  assert.equal(validMigrationSecret(secret), true);
  assert.equal(validMigrationSecret("g".repeat(64)), false);
  assert.equal(matchesBearerSecret(secret, secret), true);
  assert.equal(matchesBearerSecret("b".repeat(64), secret), false);
  assert.equal(matchesBearerSecret("short", secret), false);
  assert.equal(matchesBearerSecret("g".repeat(64), secret), false);
  assert.equal(matchesBearerSecret(secret, "g".repeat(64)), false);
  assert.equal(matchesBearerSecret(secret, "short"), false);
  assert.equal(matchesBearerSecret(null, secret), false);
});
