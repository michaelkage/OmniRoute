import test from "node:test";
import assert from "node:assert/strict";
import { validateProviderToken } from "../src/providers.mjs";

test("provider adapters reject unsupported providers before network access", async () => {
  await assert.rejects(validateProviderToken("hostinger", "not-a-real-token"), /Unsupported provider/);
});

test("provider adapters reject malformed token values", async () => {
  await assert.rejects(validateProviderToken("render", "short"), /length is invalid/);
});
