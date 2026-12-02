import test from "node:test";
import assert from "node:assert/strict";
import { validateLegacyJsonBackup } from "../../src/lib/db/legacyJsonBackup.ts";

test("accepts the current settings export envelope and optional history collections", () => {
  assert.doesNotThrow(() => validateLegacyJsonBackup({
    _meta: { version: "omniroute-v3-legacy-export" },
    settings: {},
    providerConnections: [],
    providerNodes: [],
    combos: [],
    apiKeys: [],
    teams: [{ id: "team-1", name: "Operations" }],
    apiKeyBillingTeamHistory: [],
    usageHistory: [],
    dailyTeamUsageSummary: [],
    domainCostHistory: [],
    domainBudgets: [],
  }));
});

test("accepts supported legacy exports without newer optional fields", () => {
  assert.doesNotThrow(() => validateLegacyJsonBackup({
    providerConnections: [{ id: "provider-1", provider: "openai" }],
    providerNodes: [],
  }));
});

test("rejects empty or unrelated JSON objects rather than importing an empty database", () => {
  assert.throws(() => validateLegacyJsonBackup({}), /recognized OmniRoute backup fields/);
  assert.throws(() => validateLegacyJsonBackup({ unrelated: true }), /recognized OmniRoute backup fields/);
});

test("rejects malformed collection and object field shapes", () => {
  assert.throws(() => validateLegacyJsonBackup({ providerConnections: {} }), /must be an array/);
  assert.throws(() => validateLegacyJsonBackup({ settings: [] }), /must be an object/);
  assert.throws(() => validateLegacyJsonBackup({ teams: [null] }), /non-object record/);
  assert.throws(() => validateLegacyJsonBackup({ _meta: [] , settings: {} }), /metadata field/);
  assert.throws(() => validateLegacyJsonBackup([]), /top-level object/);
});
