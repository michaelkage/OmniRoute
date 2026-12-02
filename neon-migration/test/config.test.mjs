import test from "node:test";
import assert from "node:assert/strict";
import { normalizePortalOrigin } from "../src/config.mjs";

test("normalizes a GitHub Pages project URL to the browser Origin", () => {
  assert.equal(normalizePortalOrigin("https://michaelkage.github.io/OmniRoute/setup/"), "https://michaelkage.github.io");
});

test("preserves custom HTTPS origins and ports", () => {
  assert.equal(normalizePortalOrigin("https://setup.omniroute.online:8443/path"), "https://setup.omniroute.online:8443");
});

test("rejects insecure, credential-bearing and malformed origins", () => {
  assert.equal(normalizePortalOrigin("http://example.com"), "");
  assert.equal(normalizePortalOrigin("https://user:pass@example.com"), "");
  assert.equal(normalizePortalOrigin("not a url"), "");
  assert.equal(normalizePortalOrigin(""), "");
});
