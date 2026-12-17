import test from "node:test";
import assert from "node:assert/strict";
import { buildMigrationCorsConfiguration, migrationCorsAllows } from "../src/cors.mjs";

test("builds a least-privilege CORS rule for the exact HTTPS portal origin", () => {
  const config = buildMigrationCorsConfiguration("https://michaelkage.github.io");
  assert.deepEqual(config, { CORSRules: [{
    AllowedOrigins: ["https://michaelkage.github.io"],
    AllowedMethods: ["PUT", "GET"],
    AllowedHeaders: ["content-type", "x-amz-meta-sha256", "x-amz-meta-migrationid"],
  }] });
  assert.equal(migrationCorsAllows(config, "https://michaelkage.github.io"), true);
  assert.equal(migrationCorsAllows(config, "https://attacker.example"), false);
});

test("rejects non-origin portal URLs", () => {
  for (const value of ["http://example.com", "https://example.com/path", "https://u:p@example.com", "not a URL"]) {
    assert.throws(() => buildMigrationCorsConfiguration(value));
  }
});

test("does not accept policies missing a signed upload header or method", () => {
  const config = buildMigrationCorsConfiguration("https://michaelkage.github.io");
  config.CORSRules[0].AllowedHeaders.pop();
  assert.equal(migrationCorsAllows(config, "https://michaelkage.github.io"), false);
  config.CORSRules[0].AllowedHeaders.push("x-amz-meta-migrationid");
  config.CORSRules[0].AllowedMethods = ["GET"];
  assert.equal(migrationCorsAllows(config, "https://michaelkage.github.io"), false);
});

test("rejects wildcard or broader-than-required CORS policies", () => {
  const origin = "https://michaelkage.github.io";
  const wildcardHeader = buildMigrationCorsConfiguration(origin);
  wildcardHeader.CORSRules[0].AllowedHeaders = ["*"];
  assert.equal(migrationCorsAllows(wildcardHeader, origin), false);

  const wildcardOrigin = buildMigrationCorsConfiguration(origin);
  wildcardOrigin.CORSRules[0].AllowedOrigins = ["*"];
  assert.equal(migrationCorsAllows(wildcardOrigin, origin), false);

  const extraMethod = buildMigrationCorsConfiguration(origin);
  extraMethod.CORSRules[0].AllowedMethods.push("POST");
  assert.equal(migrationCorsAllows(extraMethod, origin), false);

  const extraHeader = buildMigrationCorsConfiguration(origin);
  extraHeader.CORSRules[0].AllowedHeaders.push("authorization");
  assert.equal(migrationCorsAllows(extraHeader, origin), false);

  const extraRule = buildMigrationCorsConfiguration(origin);
  extraRule.CORSRules.push(extraRule.CORSRules[0]);
  assert.equal(migrationCorsAllows(extraRule, origin), false);
});
