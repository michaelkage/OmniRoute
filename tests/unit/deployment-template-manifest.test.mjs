import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const manifest = JSON.parse(fs.readFileSync(new URL("../../deployment-templates/omniroute/manifest.json", import.meta.url), "utf8"));
const schema = JSON.parse(fs.readFileSync(new URL("../../deployment-templates/omniroute/manifest.schema.json", import.meta.url), "utf8"));

test("deployment template manifest is versioned and schema-backed", () => {
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.product, "omniroute");
  assert.equal(schema.properties.schemaVersion.const, manifest.schemaVersion);
  assert.ok(Array.isArray(manifest.templates) && manifest.templates.length >= 1);
});

test("template IDs are unique and every preset has explicit providers and recovery", () => {
  const ids = manifest.templates.map((template) => template.id);
  assert.equal(new Set(ids).size, ids.length);
  for (const template of manifest.templates) {
    assert.match(template.id, /^[a-z0-9]+(?:-[a-z0-9]+)*$/);
    assert.match(template.version, /^\d+\.\d+\.\d+$/);
    assert.ok(["planned", "preview", "available", "deprecated"].includes(template.status));
    assert.ok(template.hosting.provider && template.database.provider);
    assert.ok(template.requiredConnections.includes(template.hosting.provider === "local-agent" ? "local-agent" : template.hosting.provider));
    assert.ok(template.recovery.length > 0);
    assert.equal(template.destructiveByDefault, false);
  }
});

test("local deployments require an enrolled outbound-only agent", () => {
  const local = manifest.templates.find((template) => template.id === "docker-local");
  assert.ok(local);
  assert.ok(local.capabilities.includes("local-agent"));
  assert.ok(local.capabilities.includes("outbound-tls"));
  assert.ok(local.requiredConnections.includes("local-agent"));
});

test("provider presets do not claim availability before adapters ship", () => {
  for (const template of manifest.templates) assert.equal(template.status, "planned");
});
