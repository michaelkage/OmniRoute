import test from "node:test";
import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { File } from "node:buffer";
import { sha256File } from "../../portal/sha256.js";

for (const bytes of [Buffer.alloc(0), Buffer.from("abc"), Buffer.from("a".repeat(1000)), randomBytes(131_073), randomBytes(2_000_000)]) {
  test(`incremental browser SHA-256 matches Node for ${bytes.length} bytes`, async () => {
    const file = new File([bytes], "fixture.bin");
    const expected = createHash("sha256").update(bytes).digest("hex");
    assert.equal(await sha256File(file), expected);
  });
}
