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
  return (configuration?.CORSRules || []).some((rule) => {
    const allowsHeader = (header) => (rule.AllowedHeaders || []).some((value) =>
      value === "*" || value.toLowerCase() === header.toLowerCase(),
    );
    return (rule.AllowedOrigins || []).includes(origin)
      && ["PUT", "GET"].every((method) => (rule.AllowedMethods || []).includes(method))
      && ["content-type", "x-amz-meta-sha256", "x-amz-meta-migrationid"].every(allowsHeader);
  });
}
