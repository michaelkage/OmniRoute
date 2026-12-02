const ARRAY_FIELDS = [
  "providerConnections",
  "providerNodes",
  "combos",
  "apiKeys",
  "teams",
  "apiKeyBillingTeamHistory",
  "usageHistory",
  "dailyTeamUsageSummary",
  "domainCostHistory",
  "domainBudgets",
] as const;

const OBJECT_FIELDS = [
  "settings",
  "modelAliases",
  "mitmAlias",
  "pricing",
  "customModels",
  "proxyConfig",
] as const;

const SUPPORTED_FIELDS = [...ARRAY_FIELDS, ...OBJECT_FIELDS];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Validate the envelope emitted by /api/settings/export-json and the older
 * db.json export variants before the legacy importer mutates SQLite.
 *
 * Unknown metadata fields remain forward-compatible, but a random JSON object
 * is not silently accepted as an empty OmniRoute database.
 */
export function validateLegacyJsonBackup(value: unknown): asserts value is Record<string, unknown> {
  if (!isRecord(value)) {
    throw new Error("JSON backup must be a top-level object.");
  }

  if (!SUPPORTED_FIELDS.some((field) => Object.prototype.hasOwnProperty.call(value, field))) {
    throw new Error("JSON file does not contain any recognized OmniRoute backup fields.");
  }

  for (const field of ARRAY_FIELDS) {
    if (!Object.prototype.hasOwnProperty.call(value, field)) continue;
    const rows = value[field];
    if (!Array.isArray(rows)) {
      throw new Error(`JSON backup field "${field}" must be an array.`);
    }
    if (rows.some((row) => !isRecord(row))) {
      throw new Error(`JSON backup field "${field}" contains a non-object record.`);
    }
  }

  for (const field of OBJECT_FIELDS) {
    if (!Object.prototype.hasOwnProperty.call(value, field)) continue;
    if (!isRecord(value[field])) {
      throw new Error(`JSON backup field "${field}" must be an object.`);
    }
  }

  if (Object.prototype.hasOwnProperty.call(value, "_meta") && !isRecord(value._meta)) {
    throw new Error('JSON backup metadata field "_meta" must be an object.');
  }
}
