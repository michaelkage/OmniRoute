import test from "node:test";
import assert from "node:assert/strict";

import {
  MAX_JSON_BYTES,
  MAX_SQLITE_BYTES,
  validateMigrationFile,
} from "./limits.js";

test("accepts supported SQLite formats at the durable 64 MiB boundary", () => {
  for (const name of ["backup.db", "backup.sqlite", "backup.sqlite3"]) {
    assert.equal(validateMigrationFile({ name, size: 4096 }), null);
    assert.equal(validateMigrationFile({ name, size: MAX_SQLITE_BYTES }), null);
    assert.match(validateMigrationFile({ name, size: MAX_SQLITE_BYTES + 1 }), /64 MiB/);
  }
});

test("accepts JSON exports only within the 8 MiB memory bound", () => {
  assert.equal(validateMigrationFile({ name: "backup.json", size: 2 }), null);
  assert.equal(validateMigrationFile({ name: "backup.json", size: MAX_JSON_BYTES }), null);
  assert.match(validateMigrationFile({ name: "backup.json", size: MAX_JSON_BYTES + 1 }), /8 MiB/);
});

test("rejects undersized, unsupported, and malformed file descriptors", () => {
  assert.match(validateMigrationFile({ name: "backup.db", size: 4095 }), /too small/);
  assert.match(validateMigrationFile({ name: "backup.json", size: 1 }), /too small/);
  assert.match(validateMigrationFile({ name: "backup.sql", size: 8192 }), /Choose a SQLite/);
  assert.match(validateMigrationFile({ name: "backup.sqlite", size: Number.MAX_SAFE_INTEGER + 1 }), /Select a supported/);
  assert.match(validateMigrationFile(null), /Select a supported/);
});
