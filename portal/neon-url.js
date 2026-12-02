export function normalizeNeonFunctionUrl(value) {
  if (typeof value !== "string" || !value.trim()) {
    throw new Error("Enter the Neon migration API URL.");
  }
  const url = new URL(value.trim());
  if (url.protocol !== "https:" || url.port || url.username || url.password || url.search || url.hash) {
    throw new Error("Use the HTTPS Neon Function invocation URL without credentials, a port, query, or fragment.");
  }
  const validHost = /^[a-z0-9-]+\.compute\.[a-z0-9-]+\.(?:us-east-2|us-east-1|eu-central-1|ap-southeast-1)\.aws\.neon\.tech$/i;
  if (!validHost.test(url.hostname) || (url.pathname !== "/" && url.pathname !== "")) {
    throw new Error("The migration API must be a Neon Function invocation URL.");
  }
  return url.origin;
}
