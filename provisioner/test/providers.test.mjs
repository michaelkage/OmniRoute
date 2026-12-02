import test from "node:test";
import assert from "node:assert/strict";
import { validateProviderToken, listProviderResources } from "../src/providers.mjs";

test("provider adapters reject unsupported providers before network access", async () => {
  await assert.rejects(validateProviderToken("hostinger", "not-a-real-token"), /Unsupported provider/);
});

test("provider adapters reject malformed token values", async () => {
  await assert.rejects(validateProviderToken("render", "short"), /length is invalid/);
});

test("Render validation preserves the /v1 API prefix and returns workspace metadata", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async (url, options) => {
    assert.equal(url.toString(), "https://api.render.com/v1/owners?limit=100");
    assert.equal(options.headers.Authorization, "Bearer render-token-long");
    return Response.json([{ owner: { id: "tea-123", name: "My workspace" } }]);
  };
  try {
    const result = await validateProviderToken("render", "render-token-long");
    assert.deepEqual(result, { accountLabel: "My workspace", resources: 1 });
  } finally { globalThis.fetch = original; }
});

test("Neon project discovery preserves the /api/v2 prefix and normalizes projects", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async (url) => {
    assert.equal(url.toString(), "https://console.neon.tech/api/v2/projects?limit=100");
    return Response.json({ projects: [{ id: "cold-water-123", name: "Production", region_id: "aws-us-east-2" }] });
  };
  try {
    const resources = await listProviderResources("neon", "neon-token-long");
    assert.deepEqual(resources, [{ id: "cold-water-123", name: "Production", region: "aws-us-east-2", createdAt: undefined }]);
  } finally { globalThis.fetch = original; }
});
