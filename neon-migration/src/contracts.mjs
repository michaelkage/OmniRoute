export function parsePositiveInteger(value, fallback) {
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : fallback;
}

export function validFormat(filename) {
  const name = String(filename || "").toLowerCase();
  if (/\.(db|sqlite|sqlite3)$/.test(name)) return "sqlite";
  if (/\.json$/.test(name)) return "json";
  return null;
}

export function validDigest(value) {
  return typeof value === "string" && /^[a-f0-9]{64}$/i.test(value);
}

export function validId(value) {
  return typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(value);
}
