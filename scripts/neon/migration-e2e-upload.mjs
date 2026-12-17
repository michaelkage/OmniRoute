#!/usr/bin/env node
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";
import { chromium } from "playwright";
import { createHash } from "node:crypto";
import Database from "better-sqlite3";

const API = process.env.OMNIROUTE_MIGRATION_API_URL?.replace(/\/$/, "");
const SECRET = process.env.OMNIROUTE_MIGRATION_SECRET;
const PORTAL_ORIGIN = process.env.OMNIROUTE_MIGRATION_PORTAL_ORIGIN;
if (!API || !SECRET || !PORTAL_ORIGIN) {
  throw new Error("Migration API URL, secret, and exact portal origin are required.");
}
const normalizedPortalOrigin = new URL(PORTAL_ORIGIN).origin;
if (normalizedPortalOrigin !== PORTAL_ORIGIN || !/^https:\/\//i.test(PORTAL_ORIGIN)) {
  throw new Error("OMNIROUTE_MIGRATION_PORTAL_ORIGIN must be an exact HTTPS origin without a path.");
}
const headers = (extra = {}) => ({ Authorization: `Bearer ${SECRET}`, ...extra });
const request = async (route, options = {}) => {
  const response = await fetch(API + route, {
    ...options, signal: AbortSignal.timeout(60_000),
    headers: headers(options.headers),
  });
  const body = await response.json().catch(() => ({}));
  return { response, body };
};
const assert = (condition, message) => { if (!condition) throw new Error(message); };
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

async function waitForHealth(url, child) {
  const deadline = Date.now() + 180_000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) throw new Error("OmniRoute source server exited before health passed.");
    try { const response = await fetch(url, { signal: AbortSignal.timeout(2500) }); if (response.ok) return; } catch {}
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error("OmniRoute source server did not become healthy.");
}

async function createRealSqlite() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "omniroute-source-"));
  const port = 32129;
  const env = {
    ...process.env,
    DATA_DIR: dir,
    PORT: String(port),
    HOSTNAME: "127.0.0.1",
    HOST: "127.0.0.1",
    OMNIROUTE_HOSTNAME: "127.0.0.1",
    OMNIROUTE_NEON_PERSISTENCE: "0",
    OMNIROUTE_REMOTE_MIGRATION_ID: "",
    OMNIROUTE_DISABLE_BACKGROUND_SERVICES: "1",
    OMNIROUTE_DISABLE_STARTUP_MODEL_CATALOG_WARMUP: "1",
    OMNIROUTE_DISABLE_LOCAL_HEALTHCHECK: "1",
    NODE_OPTIONS: "--max-old-space-size=192",
    OMNIROUTE_MEMORY_MB: "192",
    REQUIRE_API_KEY: "false",
  };
  const child = spawn(process.execPath, ["scripts/neon/remote-start.mjs"], { env, stdio: "inherit" });
  let childStopped = false;
  const stopChild = async () => {
    if (childStopped) return;
    childStopped = true;
    if (child.exitCode === null && child.signalCode === null) {
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGTERM");
      const graceful = await Promise.race([
        exited.then(() => true),
        new Promise((resolve) => setTimeout(() => resolve(false), 10_000)),
      ]);
      if (!graceful && child.exitCode === null && child.signalCode === null) {
        child.kill("SIGKILL");
        await exited;
      }
    }
  };
  try {
    await waitForHealth(`http://127.0.0.1:${port}/api/health/ping`, child);
    const dbPath = path.join(dir, "storage.sqlite");
    assert(fs.existsSync(dbPath), "App did not create its SQLite database.");
    let databaseReady = false;
    let lastDatabaseError;
    const databaseDeadline = Date.now() + 120_000;
    while (!databaseReady && Date.now() < databaseDeadline) {
      let db;
      try {
        db = new Database(dbPath, { timeout: 5_000 });
        db.pragma("busy_timeout = 5000");
        db.exec("CREATE TABLE IF NOT EXISTS migration_e2e_sentinel (id INTEGER PRIMARY KEY, value TEXT NOT NULL)");
        db.prepare("INSERT INTO migration_e2e_sentinel(value) VALUES (?)").run("omniroute-render-neon-restore-ok");
        db.close();
        databaseReady = true;
      } catch (error) {
        lastDatabaseError = error;
        try { db?.close(); } catch {}
        const message = error instanceof Error ? error.message : String(error);
        if (!/SQLITE_BUSY|SQLITE_LOCKED|database is locked/i.test(message)) throw error;
        await new Promise((resolve) => setTimeout(resolve, 1_000));
      }
    }
    if (!databaseReady) {
      throw new Error(`Source SQLite database remained locked after 120 seconds: ${lastDatabaseError?.message || "unknown lock"}`);
    }

    // Stop every application-owned SQLite connection before checkpointing
    // and reading the cold database image. TRUNCATE can remain busy while the
    // live app owns a reader connection, so never wait for it before shutdown.
    await stopChild();
    let checkpointDb;
    try {
      checkpointDb = new Database(dbPath, { timeout: 5_000 });
      checkpointDb.pragma("busy_timeout = 5000");
      const checkpoint = checkpointDb.pragma("wal_checkpoint(TRUNCATE)", { simple: false });
      if (Array.isArray(checkpoint) && Number(checkpoint[0]?.busy ?? 0) !== 0) {
        throw new Error("SQLite WAL checkpoint remained busy after the source server stopped.");
      }
    } finally {
      try { checkpointDb?.close(); } catch {}
    }
    const bytes = fs.readFileSync(dbPath);
    assert(bytes.length >= 4096, "Generated SQLite database is below the migration minimum size.");
    process.stdout.write(JSON.stringify({ sourceDatabaseBytes: bytes.length, sqliteCheckpoint: "complete", sourceServer: "stopped" }) + "\\n");
    return bytes;
  } finally {
    await stopChild();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

async function createMigration(filename, bytes, digest = sha256(bytes)) {
  const { response, body } = await request("/v1/migrations", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ filename, byteLength: bytes.length, sha256: digest }),
  });
  assert(response.status === 201, `Create migration failed: HTTP ${response.status} ${body.error || ""}`);
  return body;
}

async function uploadViaBrowser(filename, bytes) {
  const digest = sha256(bytes);
  const browser = await chromium.launch({ headless: true, args: ["--no-sandbox"] });
  let context;
  try {
    // Playwright exposes CSP bypass on BrowserContext creation, not Page.
    // This bypasses portal CSP only; browser CORS enforcement remains enabled.
    context = await browser.newContext({ bypassCSP: true });
    const page = await context.newPage();
    page.setDefaultTimeout(60_000);
    await page.goto(`${PORTAL_ORIGIN}/`, { waitUntil: "domcontentloaded", timeout: 60_000 });
    const result = await page.evaluate(async ({ api, secret, filename, digest, bytes }) => {
      const auth = { Authorization: `Bearer ${secret}` };
      const created = await fetch(api + "/v1/migrations", {
        method: "POST",
        headers: { ...auth, "Content-Type": "application/json" },
        body: JSON.stringify({ filename, byteLength: bytes.length, sha256: digest }),
      });
      const createBody = await created.json().catch(() => ({}));
      if (!created.ok) throw new Error(`Browser create failed: HTTP ${created.status} ${createBody.error || ""}`);
      const object = await fetch(createBody.upload.url, {
        method: "PUT",
        headers: createBody.upload.headers,
        body: new Blob([new Uint8Array(bytes)]),
      });
      if (!object.ok) throw new Error(`Browser object PUT failed: HTTP ${object.status}`);
      const finalized = await fetch(api + `/v1/migrations/${createBody.id}/finalize`, {
        method: "POST", headers: auth,
      });
      const finalizeBody = await finalized.json().catch(() => ({}));
      if (!finalized.ok || finalizeBody.state !== "ready") {
        throw new Error(`Browser finalize failed: HTTP ${finalized.status} ${finalizeBody.error || ""}`);
      }
      return { id: createBody.id, state: finalizeBody.state, origin: location.origin };
    }, { api: API, secret: SECRET, filename, digest, bytes: Array.from(bytes) });
    assert(result.origin === normalizedPortalOrigin, `Unexpected browser origin: ${result.origin}`);
    return result;
  } finally {
    await context?.close();
    await browser.close();
  }
}

async function uploadAndFinalize(filename, bytes, digest = sha256(bytes), uploadBytes = bytes) {
  const created = await createMigration(filename, bytes, digest);
  const put = await fetch(created.upload.url, {
    method: "PUT", headers: created.upload.headers, body: uploadBytes,
    signal: AbortSignal.timeout(60_000),
  });
  assert(put.ok, `Object upload failed: HTTP ${put.status}`);
  const finalized = await request(`/v1/migrations/${created.id}/finalize`, { method: "POST" });
  return { id: created.id, finalizeStatus: finalized.response.status, finalized: finalized.body };
}

async function expectFinalizeFailure(filename, declaredBytes, declaredDigest, uploadBytes, expectedStatus) {
  const created = await createMigration(filename, declaredBytes, declaredDigest);
  const put = await fetch(created.upload.url, {
    method: "PUT", headers: created.upload.headers, body: uploadBytes,
    signal: AbortSignal.timeout(60_000),
  });
  assert(put.ok, `Test object PUT failed unexpectedly: HTTP ${put.status}`);
  const finalized = await request(`/v1/migrations/${created.id}/finalize`, { method: "POST" });
  assert(finalized.response.status === expectedStatus,
    `Expected finalize HTTP ${expectedStatus}, got ${finalized.response.status}: ${finalized.body.error || ""}`);
  return created.id;
}

async function reclaim(id) {
  const result = await request(`/v1/migrations/${id}/claim`, { method: "POST" });
  assert(result.response.ok, `Expired lease was not recoverable: HTTP ${result.response.status}`);
  await request(`/v1/migrations/${id}/fail`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ claimToken: result.body.claimToken, failureCode: "interrupted_install" }),
  });
  process.stdout.write(JSON.stringify({ leaseRecovery: "passed", migrationId: id }) + "\n");
}

async function main() {
  if (process.env.OMNIROUTE_E2E_RECLAIM_ID) return reclaim(process.env.OMNIROUTE_E2E_RECLAIM_ID);
  if (process.argv[2] === "--reclaim") return reclaim(process.argv[3]);
  // Bucket CORS is configured separately by configure-cors.mjs and read back
  // before this browser test. The real browser PUT below verifies both the
  // Function API CORS and private Object Storage CORS from the exact Pages origin.
  process.stdout.write(JSON.stringify({ bucketCors: "preconfigured", browserCorsVerification: "starting", origin: PORTAL_ORIGIN }) + "\n");
  const sqlite = await createRealSqlite();
  const sqliteResult = await uploadViaBrowser("omniroute-e2e.sqlite", sqlite);
  assert(sqliteResult.state === "ready", "Browser SQLite upload did not finalize.");

  const json = Buffer.from(JSON.stringify({
    settings: {},
    providerConnections: [],
    providerNodes: [],
    combos: [],
    apiKeys: [],
    teams: [],
    apiKeyBillingTeamHistory: [],
    _meta: { version: "omniroute-v3-legacy-export", exportedAt: new Date().toISOString() },
  }));
  const jsonResult = await uploadViaBrowser("omniroute-e2e.json", json);
  assert(jsonResult.state === "ready", "Browser JSON upload did not finalize.");
  process.stdout.write(JSON.stringify({ browserCors: "passed", origin: PORTAL_ORIGIN }) + "\n");

  const tampered = Buffer.from(sqlite);
  tampered[tampered.length - 1] ^= 0x01;
  const checksumId = await expectFinalizeFailure("omniroute-checksum-mismatch.sqlite", sqlite, sha256(sqlite), tampered, 422);

  const interrupted = await createMigration("omniroute-interrupted.sqlite", sqlite);
  const half = sqlite.subarray(0, Math.floor(sqlite.length / 2));
  const partialPut = await fetch(interrupted.upload.url, {
    method: "PUT", headers: interrupted.upload.headers, body: half,
    signal: AbortSignal.timeout(60_000),
  });
  assert(partialPut.ok, `Partial object PUT failed unexpectedly: HTTP ${partialPut.status}`);
  const interruptedFinalize = await request(`/v1/migrations/${interrupted.id}/finalize`, { method: "POST" });
  assert(!interruptedFinalize.response.ok, "Interrupted upload was incorrectly finalized.");

  const concurrency = await uploadAndFinalize("omniroute-concurrency.sqlite", sqlite);
  const claims = await Promise.all([
    request(`/v1/migrations/${concurrency.id}/claim`, { method: "POST" }),
    request(`/v1/migrations/${concurrency.id}/claim`, { method: "POST" }),
  ]);
  assert(claims.filter((claim) => claim.response.ok).length === 1, "Concurrent claims did not produce exactly one lease owner.");
  assert(claims.filter((claim) => claim.response.status === 409).length === 1, "Losing concurrent claim did not receive HTTP 409.");
  const winningClaim = claims.find((claim) => claim.response.ok);
  await request(`/v1/migrations/${concurrency.id}/fail`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ claimToken: winningClaim.body.claimToken, failureCode: "interrupted_install" }),
  });

  const lease = await uploadAndFinalize("omniroute-lease-recovery.sqlite", sqlite);
  const firstClaim = await request(`/v1/migrations/${lease.id}/claim`, { method: "POST" });
  assert(firstClaim.response.ok, "Could not acquire initial lease for recovery test.");

  const purge = await uploadAndFinalize("omniroute-explicit-purge.sqlite", sqlite);
  const purgeClaim = await request(`/v1/migrations/${purge.id}/claim`, { method: "POST" });
  assert(purgeClaim.response.ok, "Could not claim migration for explicit purge test.");
  await request(`/v1/migrations/${purge.id}/fail`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ claimToken: purgeClaim.body.claimToken, failureCode: "interrupted_install" }),
  });
  const purged = await request(`/v1/admin/migrations/${purge.id}/purge`, { method: "POST" });
  assert(purged.response.ok, `Explicit purge failed: HTTP ${purged.response.status}`);

  const result = {
    sqliteMigrationId: sqliteResult.id,
    jsonMigrationId: jsonResult.id,
    checksumMismatchRejected: true,
    interruptedUploadRejected: true,
    concurrentClaims: claims.map((claim) => claim.response.status),
    leaseRecoveryMigrationId: lease.id,
    purgedMigrationId: purge.id,
    checksumMismatchMigrationId: checksumId,
    interruptedMigrationId: interrupted.id,
  };
  process.stdout.write(JSON.stringify(result) + "\n");
  return result;
}
main().then((result) => {
  if (process.env.E2E_KEEP_ALIVE !== "1") return;
  const server = http.createServer((req, res) => {
    if (req.url === "/healthz") {
      res.writeHead(200, { "Content-Type": "application/json", "Cache-Control": "no-store" });
      res.end(JSON.stringify({ ok: true, result }));
    } else {
      res.writeHead(404);
      res.end();
    }
  });
  server.listen(Number(process.env.PORT || 10000), "0.0.0.0");
}).catch((error) => {
  process.stderr.write(`[migration-e2e] ${error.message}\\n`);
  process.exitCode = 1;
});
