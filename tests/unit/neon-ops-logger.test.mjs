import test from "node:test";
import assert from "node:assert/strict";

import { formatBytes, logOps } from "../../scripts/neon/ops-logger.mjs";

test("formatBytes renders bounded binary units", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(1024), "1.00 KiB");
  assert.equal(formatBytes(1024 ** 2), "1.00 MiB");
  assert.equal(formatBytes(Number.NaN), "unknown");
});

test("logOps emits timestamped, scoped, machine-readable detail", () => {
  const original = console.log;
  let output = "";
  console.log = (line) => { output = String(line); };
  try {
    logOps("NEON-PERSISTENCE", "snapshot.complete", { durationMs: 42, bytes: 1024 }, "success");
  } finally {
    console.log = original;
  }

  assert.match(output, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z ✓ \[NEON-PERSISTENCE\] snapshot\.complete /);
  assert.match(output, /"durationMs":42/);
  assert.match(output, /"bytes":1024/);
});
