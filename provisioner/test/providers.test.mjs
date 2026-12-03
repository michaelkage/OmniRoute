import test from "node:test";
import assert from "node:assert/strict";
import { validateProviderToken, listProviderResources, createRenderService } from "../src/providers.mjs";

test("provider adapters reject unsupported providers before network access", async () => {
  await assert.rejects(validateProviderToken("unknown-provider", "not-a-real-token"), /Unsupported provider/);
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

test("Supabase management API token validation and project listing", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async (url) => {
    assert.equal(url.toString(), "https://api.supabase.com/v1/projects");
    return Response.json([{ id: "legacy-id", ref: "abcdefghijklmnopqrst", name: "Supabase app", region: "us-east-1" }]);
  };
  try {
    const result = await validateProviderToken("supabase", "supabase-token-long");
    assert.deepEqual(result, { accountLabel: "Supabase account", resources: 1 });
    const resources = await listProviderResources("supabase", "supabase-token-long");
    assert.equal(resources[0].id, "abcdefghijklmnopqrst");
  } finally { globalThis.fetch = original; }
});

test("Hostinger token discovery is read-only and lists existing VPS instances", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async (url) => {
    assert.equal(url.toString(), "https://developers.hostinger.com/api/vps/v1/virtual-machines");
    return Response.json({ data: [{ id: 42, hostname: "omni-vps", ip_address: "203.0.113.10", state: "running" }] });
  };
  try {
    const result = await validateProviderToken("hostinger", "hostinger-token-long");
    assert.deepEqual(result, { accountLabel: "Hostinger account", resources: 1 });
    const resources = await listProviderResources("hostinger", "hostinger-token-long");
    assert.deepEqual(resources, [{ id: "42", name: "omni-vps", ipAddress: "203.0.113.10", state: "running" }]);
  } finally { globalThis.fetch = original; }
});

test("Render service provisioning sends Docker settings in the service request envelope", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async (url, options) => {
    assert.equal(url.toString(), "https://api.render.com/v1/services");
    const body = JSON.parse(options.body);
    assert.equal(body.type, "web_service");
    assert.equal(body.dockerfilePath, "./Dockerfile.render");
    assert.equal(body.dockerContext, ".");
    assert.equal(body.serviceDetails.runtime, "docker");
    assert.equal(body.serviceDetails.healthCheckPath, "/api/health");
    assert.equal("dockerfilePath" in body.serviceDetails, false);
    return Response.json({ service: { id: "srv-test" }, deployId: "dep-test" }, { status: 201 });
  };
  try {
    const result = await createRenderService("render-token-long", {
      name: "omniroute-test", ownerId: "tea-test", repo: "https://github.com/michaelkage/OmniRoute",
      branch: "feature/render-free-deployment", region: "oregon", plan: "free", env: { NODE_ENV: "production" }
    });
    assert.equal(result.service.id, "srv-test");
  } finally { globalThis.fetch = original; }
});
