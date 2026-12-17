export function buildMigrationCorsConfiguration(origin) {
  const parsed = new URL(origin);
  if (parsed.protocol !== "https:" || parsed.origin !== origin || parsed.username || parsed.password) {
    throw new TypeError("Portal origin must be an exact HTTPS origin without credentials, path, query, or fragment.");
  }
  return {
    CORSRules: [{
      AllowedOrigins: [origin],
      AllowedMethods: ["PUT", "GET"],
      AllowedHeaders: ["content-type", "x-amz-meta-sha256", "x-amz-meta-migrationid"],
    }],
  };
}

export function migrationCorsAllows(configuration, origin) {
  const rules = configuration?.CORSRules;
  if (!Array.isArray(rules) || rules.length !== 1) return false;

  const rule = rules[0];
  const exactMembers = (actual, expected, normalize) => {
    if (!Array.isArray(actual) || actual.length !== expected.length) return false;
    const values = actual.map((value) => typeof value === "string" ? normalize(value) : null);
    return values.every((value) => value !== null) &&
      expected.every((value) => values.includes(normalize(value)));
  };

  return exactMembers(rule.AllowedOrigins, [origin], (value) => value)
    && exactMembers(rule.AllowedMethods, ["PUT", "GET"], (value) => value.toUpperCase())
    && exactMembers(
      rule.AllowedHeaders,
      ["content-type", "x-amz-meta-sha256", "x-amz-meta-migrationid"],
      (value) => value.toLowerCase(),
    );
}
