import test from "node:test";
import assert from "node:assert/strict";
import { normalizeNeonFunctionUrl } from "./neon-url.js";

test("accepts branch-scoped Neon Function invocation URLs", () => {
  assert.equal(
    normalizeNeonFunctionUrl("https://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech"),
    "https://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech",
  );
});

test("rejects non-Neon hosts and URLs with mutable request components", () => {
  for (const value of [
    "http://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech",
    "https://example.com",
    "https://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech/path",
    "https://user:pass@br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech",
    "https://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech:8443",
    "https://br-example-omnimigrate.compute.c-2.us-east-2.aws.neon.tech?x=1",
  ]) assert.throws(() => normalizeNeonFunctionUrl(value));
});
