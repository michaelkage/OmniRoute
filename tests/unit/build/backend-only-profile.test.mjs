import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import {
  BACKEND_ONLY_STUB_MARKER,
  isBackendOnlyBuild,
  isContributorBuild,
  shouldBuildStandalone,
  stubDashboardPages,
  restoreDashboardPages,
} from "../../../scripts/build/backendOnlyPages.mjs";

test("API-only build is opt-in and does not change the default build", () => {
  assert.equal(isBackendOnlyBuild({}), false);
  assert.equal(isBackendOnlyBuild({ OMNIROUTE_BUILD_BACKEND_ONLY: "1" }), true);
  assert.equal(isBackendOnlyBuild({ OMNIROUTE_BUILD_PROFILE: "backend" }), true);
  assert.equal(isBackendOnlyBuild({ OMNIROUTE_BUILD_PROFILE: "contributor" }), true);
  assert.equal(isBackendOnlyBuild({ OMNIROUTE_BUILD_BACKEND_ONLY: "true" }), false);
  assert.equal(isContributorBuild({ OMNIROUTE_BUILD_PROFILE: "contributor" }), true);
  assert.equal(isContributorBuild({ OMNIROUTE_BUILD_PROFILE: "backend" }), false);
  assert.equal(shouldBuildStandalone({}), true);
  assert.equal(shouldBuildStandalone({ OMNIROUTE_BUILD_PROFILE: "contributor" }), false);
});

test("API-only build stubs UI entries but preserves HTTP handlers and metadata routes", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "omniroute-api-only-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  const app = path.join(root, "src", "app");
  const dashboard = path.join(app, "(dashboard)", "dashboard");
  const api = path.join(app, "api", "v1", "models");
  fs.mkdirSync(dashboard, { recursive: true });
  fs.mkdirSync(api, { recursive: true });

  const originalRootLayout = 'export default function RootLayout({ children }) { return <html><body>{children}</body></html>; }\n';
  const originalDashboardPage = 'export default function DashboardPage() { return <main>dashboard</main>; }\n';
  const originalApiRoute = '"use server";\nexport async function GET() { return Response.json({ data: [] }); }\n';
  const originalRobots = 'export default function robots() { return { rules: { userAgent: "*" } }; }\n';

  fs.writeFileSync(path.join(app, "layout.tsx"), originalRootLayout);
  fs.writeFileSync(path.join(dashboard, "page.tsx"), originalDashboardPage);
  fs.writeFileSync(path.join(api, "route.ts"), originalApiRoute);
  fs.writeFileSync(path.join(app, "robots.ts"), originalRobots);

  const stubbed = stubDashboardPages(root, { log() {}, warn() {}, error() {} });
  assert.ok(stubbed.length >= 3);
  assert.match(fs.readFileSync(path.join(app, "layout.tsx"), "utf8"), new RegExp(BACKEND_ONLY_STUB_MARKER));
  assert.match(fs.readFileSync(path.join(dashboard, "page.tsx"), "utf8"), new RegExp(BACKEND_ONLY_STUB_MARKER));
  assert.doesNotMatch(fs.readFileSync(path.join(api, "route.ts"), "utf8"), /^\s*["']use server["'];/);
  assert.match(fs.readFileSync(path.join(api, "route.ts"), "utf8"), /export async function GET/);
  assert.equal(fs.readFileSync(path.join(app, "robots.ts"), "utf8"), originalRobots);

  restoreDashboardPages(stubbed, { log() {}, error() {} });
  assert.equal(fs.readFileSync(path.join(app, "layout.tsx"), "utf8"), originalRootLayout);
  assert.equal(fs.readFileSync(path.join(dashboard, "page.tsx"), "utf8"), originalDashboardPage);
  assert.equal(fs.readFileSync(path.join(api, "route.ts"), "utf8"), originalApiRoute);
});
