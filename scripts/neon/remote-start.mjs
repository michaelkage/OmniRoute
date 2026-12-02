#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { createHash } from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { Readable } from "node:stream";
import { migrationMarkerPath, readMigrationMarker, installedMigrationMatches, writeMigrationMarker, installFileNoReplace } from "./remote-files.mjs";
import { formatBytes, logOps } from "./ops-logger.mjs";

const DATA_DIR = path.resolve(process.env.DATA_DIR || path.join(os.homedir(), ".omniroute"));
const SQLITE_PATH = path.join(DATA_DIR, "storage.sqlite");
const JSON_PATH = path.join(DATA_DIR, "db.json");
const API = process.env.OMNIROUTE_MIGRATION_API_URL?.replace(/\/$/, "");
const SECRET = process.env.OMNIROUTE_MIGRATION_SECRET;
const MIGRATION_ID = process.env.OMNIROUTE_REMOTE_MIGRATION_ID;
const PORT = Number(process.env.PORT || process.env.OMNIROUTE_PORT || 20128);
const HEALTH_URL = `http://127.0.0.1:${PORT}/api/health/ping`;
function configuredLimit(value, fallback, ceiling) {
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed > 0 ? Math.min(parsed, ceiling) : fallback;
}
const MAX_BYTES = configuredLimit(process.env.OMNIROUTE_MIGRATION_MAX_BYTES, 64 * 1024 ** 2, 64 * 1024 ** 2);
const MAX_JSON_BYTES = configuredLimit(process.env.OMNIROUTE_MIGRATION_MAX_JSON_BYTES, 8 * 1024 ** 2, 8 * 1024 ** 2);

function log(message, level = "info", details = {}) { logOps("REMOTE-MIGRATION", message, details, level); }
function authHeaders(extra = {}) {
  if (!API || !SECRET) throw new Error("Remote migration requires OMNIROUTE_MIGRATION_API_URL and OMNIROUTE_MIGRATION_SECRET.");
  return { Authorization: `Bearer ${SECRET}`, ...extra };
}
async function apiRequest(pathname, options = {}) {
  const response = await fetch(API + pathname, {
    ...options,
    signal: options.signal ?? AbortSignal.timeout(15_000),
    headers: authHeaders(options.headers),
  });
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = new Error(body.error || `Migration API returned HTTP ${response.status}`);
    error.status = response.status;
    throw error;
  }
  return body;
}
function validateJsonEnvelope(filePath) {
  const size = fs.statSync(filePath).size;
  const fd = fs.openSync(filePath, "r");
  try {
    const head = Buffer.alloc(Math.min(4096, size));
    fs.readSync(fd, head, 0, head.length, 0);
    const tail = Buffer.alloc(Math.min(4096, size));
    fs.readSync(fd, tail, 0, tail.length, Math.max(0, size - tail.length));
    if (!head.toString("utf8").trimStart().startsWith("{") ||
        !tail.toString("utf8").trimEnd().endsWith("}")) {
      throw new Error("JSON export must be a top-level object.");
    }
  } finally {
    fs.closeSync(fd);
  }
}
function validateSqlite(filePath) {
  const integrity = spawnSync("sqlite3", [filePath, "PRAGMA integrity_check;"], { encoding: "utf8", timeout: 120_000 });
  if (integrity.error || integrity.status !== 0 || integrity.stdout.trim() !== "ok") {
    throw new Error("SQLite integrity check failed or sqlite3 is unavailable.");
  }
  const tables = spawnSync("sqlite3", [filePath, "SELECT name FROM sqlite_master WHERE type='table';"], { encoding: "utf8", timeout: 30_000 });
  if (tables.error || tables.status !== 0) throw new Error("Could not inspect SQLite schema.");
  const names = new Set(tables.stdout.split(/\r?\n/).filter(Boolean));
  for (const table of ["provider_connections", "provider_nodes", "combos", "api_keys"]) {
    if (!names.has(table)) throw new Error(`SQLite database is missing required table: ${table}`);
  }
}
async function downloadAndInstall(claim) {
  if (!Number.isSafeInteger(claim.byteLength) ||
      claim.byteLength < (claim.format === "sqlite" ? 4096 : 2) ||
      claim.byteLength > (claim.format === "json" ? MAX_JSON_BYTES : MAX_BYTES)) {
    throw new Error("Migration size is outside the configured limit.");
  }
  const target = claim.format === "sqlite" ? SQLITE_PATH : claim.format === "json" ? JSON_PATH : null;
  if (!target) throw new Error("Migration format is unsupported.");
  fs.mkdirSync(DATA_DIR, { recursive: true, mode: 0o700 });
  if (fs.existsSync(SQLITE_PATH) || fs.existsSync(JSON_PATH)) {
    throw new Error("A local OmniRoute database already exists. Refusing to overwrite it.");
  }

  const tempPath = path.join(DATA_DIR, `.remote-migration-${claim.id}.tmp`);
  fs.rmSync(tempPath, { force: true });
  const startedAt = Date.now();
  log("download.begin", "progress", { migrationId: claim.id, format: claim.format, expectedBytes: claim.byteLength, expectedSize: formatBytes(claim.byteLength) });
  const response = await fetch(claim.downloadUrl, { redirect: "error", signal: AbortSignal.timeout(10 * 60_000) });
  if (!response.ok || !response.body) throw new Error(`Could not download migration object (HTTP ${response.status}).`);
  log("download.response", "info", { migrationId: claim.id, status: response.status, contentLength: response.headers.get("content-length") || "not-provided" });
  const hash = createHash("sha256");
  let bytes = 0;
  const limit = claim.format === "json" ? MAX_JSON_BYTES : MAX_BYTES;
  const verifier = new Transform({
    transform(chunk, _encoding, callback) {
      bytes += chunk.length;
      if (bytes > claim.byteLength || bytes > limit) return callback(new Error("Migration download exceeded its declared size."));
      hash.update(chunk);
      callback(null, chunk);
    },
  });
  let markerWritten = false;
  try {
    await pipeline(Readable.fromWeb(response.body), verifier, fs.createWriteStream(tempPath, { flags: "wx", mode: 0o600 }));
    log("download.complete", "success", { migrationId: claim.id, bytes, size: formatBytes(bytes), durationMs: Date.now() - startedAt });
    const actualSha256 = hash.digest("hex");
    if (bytes !== claim.byteLength || actualSha256 !== claim.sha256) {
      log("download.integrity.failed", "error", { migrationId: claim.id, actualBytes: bytes, expectedBytes: claim.byteLength, sha256Matches: actualSha256 === claim.sha256 });
      throw new Error("Migration download failed its size or SHA-256 verification.");
    }
    log("download.integrity.passed", "success", { migrationId: claim.id, sha256Prefix: actualSha256.slice(0, 16) });
    const validationStartedAt = Date.now();
    if (claim.format === "sqlite") {
      log("sqlite.integrity.begin", "progress", { migrationId: claim.id });
      validateSqlite(tempPath);
      log("sqlite.integrity.passed", "success", { migrationId: claim.id, durationMs: Date.now() - validationStartedAt });
    } else {
      validateJsonEnvelope(tempPath);
      log("json.envelope.passed", "success", { migrationId: claim.id, durationMs: Date.now() - validationStartedAt });
    }

    if (fs.existsSync(SQLITE_PATH) || fs.existsSync(JSON_PATH)) {
      throw new Error("A local OmniRoute database appeared during restore. Refusing to overwrite it.");
    }
    const fd = fs.openSync(tempPath, "r");
    try { fs.fsyncSync(fd); } finally { fs.closeSync(fd); }

    writeMigrationMarker(DATA_DIR, claim);
    markerWritten = true;
    installFileNoReplace(tempPath, target);
    log("restore.install.complete", "success", { migrationId: claim.id, format: claim.format, bytes, size: formatBytes(bytes), target, totalDurationMs: Date.now() - startedAt });
  } catch (error) {
    fs.rmSync(tempPath, { force: true });
    if (markerWritten && !fs.existsSync(target)) {
      fs.rmSync(migrationMarkerPath(DATA_DIR, claim.id), { force: true });
    }
    throw error;
  }
}
function startServer() {
  const child = spawn(process.execPath, ["dev/run-standalone.mjs"], {
    stdio: "inherit",
    env: process.env,
  });
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.on(signal, () => child.kill(signal));
  }
  return child;
}
function startLeaseHeartbeat(claim) {
  let lastError = null;
  const timer = setInterval(async () => {
    try {
      await apiRequest(`/v1/migrations/${claim.id}/renew`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ claimToken: claim.claimToken }),
      });
      lastError = null;
    } catch (error) {
      lastError = error;
      log("restore.lease.renew.failed", "warn", { migrationId: claim.id, error: error.message });
    }
  }, 60_000);
  timer.unref?.();
  return {
    assertHealthy() {
      if (lastError) throw new Error(`Restore lease could not be renewed: ${lastError.message}`);
    },
    stop() { clearInterval(timer); },
  };
}
async function waitForDatabaseHealth(child) {
  const startedAt = Date.now();
  const deadline = startedAt + 5 * 60_000;
  let attempts = 0;
  log("application.health.wait", "progress", { url: HEALTH_URL, timeoutMs: 300000 });
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) throw new Error(`OmniRoute exited before becoming healthy (code ${child.exitCode ?? child.signalCode}).`);
    try {
      const response = await fetch(HEALTH_URL, { signal: AbortSignal.timeout(2500) });
      attempts += 1;
      if (response.ok) {
        log("application.health.ready", "success", { status: response.status, attempts, durationMs: Date.now() - startedAt });
        return;
      }
    } catch { /* The server is still starting. */ }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error("OmniRoute did not pass its database health check within five minutes.");
}

async function runClaimedMigration(claim, alreadyInstalled = false) {
  const migrationStartedAt = Date.now();
  log("restore.claim.acquired", "success", { migrationId: claim.id, format: claim.format, bytes: claim.byteLength, alreadyInstalled });
  process.env.OMNIROUTE_SKIP_NEON_SNAPSHOT_RESTORE = "1";
  if (alreadyInstalled) writeMigrationMarker(DATA_DIR, claim);
  const lease = startLeaseHeartbeat(claim);
  let child = null;
  let exitPromise = null;
  try {
    if (!alreadyInstalled) {
      await downloadAndInstall(claim);
      process.env.OMNIROUTE_SKIP_NEON_SNAPSHOT_RESTORE = "1";
    }
    lease.assertHealthy();
    child = startServer();
    exitPromise = new Promise((resolve) => {
      child.once("exit", (code, signal) => resolve(code ?? (signal ? 1 : 0)));
    });
    await waitForDatabaseHealth(child);
    lease.assertHealthy();
    if (claim.format === "json" &&
        (!fs.existsSync(JSON_PATH + ".migrated") || fs.existsSync(JSON_PATH))) {
      throw new Error("OmniRoute did not complete its existing JSON-to-SQLite migration.");
    }
    await apiRequest(`/v1/migrations/${claim.id}/complete`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ claimToken: claim.claimToken }),
    });
    fs.rmSync(migrationMarkerPath(DATA_DIR, claim.id), { force: true });
    log("restore.complete", "success", { migrationId: claim.id, format: claim.format, durationMs: Date.now() - migrationStartedAt });
  } catch (error) {
    log("restore.failed", "error", { migrationId: claim.id, error: error.message, durationMs: Date.now() - migrationStartedAt });
    await apiRequest(`/v1/migrations/${claim.id}/fail`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ claimToken: claim.claimToken, failureCode: child ? "application_not_healthy" : "download_or_validation_failed" }),
    }).catch(() => {});
    if (child) child.kill("SIGTERM");
    throw error;
  } finally {
    lease.stop();
  }
  const exitCode = await exitPromise;
  process.exitCode = exitCode;
}

async function acquireExistingMigrationLease(id, status) {
  const marker = readMigrationMarker(DATA_DIR, id);
  const markerToken = marker?.claimToken;
  if (status.state === "restoring" && status.claimLeaseUntil &&
      new Date(status.claimLeaseUntil).getTime() > Date.now() &&
      typeof markerToken === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(markerToken)) {
    try {
      await apiRequest(`/v1/migrations/${id}/renew`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ claimToken: markerToken }),
      });
      const renewed = await apiRequest(`/v1/migrations/${id}/renew`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ claimToken: markerToken }) });
      return { ...status, id, claimToken: markerToken, downloadUrl: renewed.downloadUrl };
    } catch {
      // A persisted marker can resume only its own lease; otherwise reclaim below.
    }
  }
  return apiRequest(`/v1/migrations/${id}/claim`, { method: "POST" });
}

async function claimMigrationWhenAvailable(id, initialStatus) {
  const deadline = Date.now() + 16 * 60_000;
  let status = initialStatus;
  if (status?.state === "restoring" && readMigrationMarker(DATA_DIR, id)?.claimToken) {
    try {
      return await acquireExistingMigrationLease(id, status);
    } catch (error) {
      if (error.status !== 409) throw error;
    }
  }
  while (Date.now() < deadline) {
    try {
      return await apiRequest(`/v1/migrations/${id}/claim`, { method: "POST" });
    } catch (error) {
      if (error.status !== 409) throw error;
      status = await apiRequest(`/v1/migrations/${id}/status`);
      if (status.state !== "restoring") {
        throw new Error(`Migration cannot be claimed from state ${status.state}.`);
      }
      const leaseUntil = status.claimLeaseUntil ? new Date(status.claimLeaseUntil).getTime() : 0;
      if (leaseUntil <= Date.now()) continue;
      const waitMs = Math.min(10_000, Math.max(1000, leaseUntil - Date.now()));
      log(`Another instance owns the restore lease until ${new Date(leaseUntil).toISOString()}; waiting before retrying claim.`);
      await new Promise((resolve) => setTimeout(resolve, waitMs));
    }
  }
  throw new Error("Timed out waiting for the active restore lease to expire.");
}

async function main() {
  const startupStartedAt = Date.now();
  fs.mkdirSync(DATA_DIR, { recursive: true, mode: 0o700 });
  const hasLocalDb = fs.existsSync(SQLITE_PATH) || fs.existsSync(JSON_PATH);
  const markerExists = Boolean(MIGRATION_ID && fs.existsSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID)));
  log("startup.inspect", "info", { dataDir: DATA_DIR, hasLocalDatabase: hasLocalDb, migrationSelected: Boolean(MIGRATION_ID), migrationMarkerPresent: markerExists, neonPersistence: process.env.OMNIROUTE_NEON_PERSISTENCE === "1" });

  if (MIGRATION_ID && markerExists && hasLocalDb) {
    process.env.OMNIROUTE_SKIP_NEON_SNAPSHOT_RESTORE = "1";
    let status = null;
    try {
      status = await apiRequest(`/v1/migrations/${MIGRATION_ID}/status`);
    } catch (error) {
      if (error.status === 404) {
        fs.rmSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID), { force: true });
        log("Migration metadata has expired; retaining the verified local database.");
      } else {
        log(`Migration API unavailable; retaining the verified local database and retrying migration confirmation on the next boot: ${error.message}`);
      }
    }
    if (status?.state === "completed") {
      fs.rmSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID), { force: true });
      log("Previously completed remote migration found; starting the existing local database.");
    } else if (status) {
      let claim = null;
      try {
        claim = await acquireExistingMigrationLease(MIGRATION_ID, status);
      } catch (error) {
        log(`Could not renew or reclaim the migration lease; starting the verified local database without changing it: ${error.message}`);
      }
      if (claim && !(await installedMigrationMatches({ dataDir: DATA_DIR, sqlitePath: SQLITE_PATH, jsonPath: JSON_PATH, claim }))) {
        await apiRequest(`/v1/migrations/${MIGRATION_ID}/fail`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ claimToken: claim.claimToken, failureCode: "installed_file_mismatch" }),
        }).catch(() => {});
        fs.rmSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID), { force: true });
        log("Local database no longer matches the staged migration. It was not overwritten.");
      } else if (claim) {
        await runClaimedMigration(claim, true);
        return;
      }
    }
  } else if (MIGRATION_ID && !hasLocalDb) {
    let status;
    try {
      status = await apiRequest(`/v1/migrations/${MIGRATION_ID}/status`);
    } catch (error) {
      if (error.status !== 404) throw error;
      log("Remote migration metadata has expired or was removed. Falling back to Neon snapshot restore.");
    }
    const completedAt = status?.completedAt ? new Date(status.completedAt).getTime() : 0;
    const hasCompletedBackup = completedAt > 0;
    const completedExpired = status?.state === "completed" && !hasCompletedBackup;
    const uploadExpired = status && status.state !== "completed" && !hasCompletedBackup &&
      status.expiresAt && new Date(status.expiresAt).getTime() <= Date.now();
    if (!status || completedExpired || uploadExpired) {
      if (markerExists) fs.rmSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID), { force: true });
      log("Remote migration is outside its recovery window. Starting with Neon snapshot fallback.");
    } else {
      if (markerExists) fs.rmSync(migrationMarkerPath(DATA_DIR, MIGRATION_ID), { force: true });
      // Never fail a restoring migration merely because this boot has no local
      // files. Another instance may own a live lease and be writing its restore.
      // The claim endpoint is the only authority allowed to reclaim an expired lease.
      const claim = await claimMigrationWhenAvailable(MIGRATION_ID, status);
      const alreadyInstalled = await installedMigrationMatches({ dataDir: DATA_DIR, sqlitePath: SQLITE_PATH, jsonPath: JSON_PATH, claim });
      await runClaimedMigration(claim, alreadyInstalled);
      return;
    }
  } else if (MIGRATION_ID && hasLocalDb) {
    log("A local database exists without a matching remote-migration marker. Remote restore was skipped to protect it.");
  } else if (API || SECRET) {
    log("Migration settings are incomplete or no migration ID was selected; normal startup continues.");
  }

  const child = startServer();
  const exitCode = await new Promise((resolve) => child.once("exit", (code, signal) => resolve(code ?? (signal ? 1 : 0))));
  process.exitCode = exitCode;
  log("startup.server.exited", exitCode === 0 ? "success" : "error", { exitCode, durationMs: Date.now() - startupStartedAt });
}
main().catch((error) => {
  log("startup.blocked", "error", { error: error instanceof Error ? error.message : String(error), stack: error instanceof Error ? error.stack : undefined });
  process.exitCode = 1;
});
