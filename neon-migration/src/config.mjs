export function normalizePortalOrigin(value) {
  if (typeof value !== "string" || !value.trim()) return "";
  try {
    const parsed = new URL(value.trim());
    if (parsed.protocol !== "https:" || parsed.username || parsed.password || parsed.origin === "null") return "";
    return parsed.origin;
  } catch {
    return "";
  }
}
