import test from "node:test";
import assert from "node:assert/strict";

import { isCodexOptionalNativeRequireWarning } from "../../scripts/build/knownBuildWarnings.mjs";

test("only the intentional Codex optional native require warning is allow-listed", () => {
  const message = "Critical dependency: require function is used in a way in which dependencies cannot be statically extracted";
  assert.equal(isCodexOptionalNativeRequireWarning({
    module: { resource: "/app/open-sse/executors/codex.ts" },
    message,
  }), true);
  assert.equal(isCodexOptionalNativeRequireWarning({
    module: { resource: "/app/open-sse/executors/other.ts" },
    message,
  }), false);
  assert.equal(isCodexOptionalNativeRequireWarning({
    module: { resource: "/app/open-sse/executors/codex.ts" },
    message: "a different warning",
  }), false);
});
