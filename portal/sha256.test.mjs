import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { File } from "node:buffer";
import { sha256File } from "./sha256.js";

for (const value of ["", "abc", "a".repeat(1000), "x".repeat(1_000_000)]) {
  test(\`streams SHA-256 correctly for \${value.length} bytes\`, async () => {
    const file = new File([value], "fixture.bin");
    const expected = createHash("sha256").update(value).digest("hex");
    assert.equal(await sha256File(file), expected);
  });
}
