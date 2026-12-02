#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { createHash } from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { Readable } from "node:stream";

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
const MAX_BYTES = configuredLimit(process.env.OMNIROUTE_MIGRATION_MAX_BYTES, 4 * 1024 ** 3, 4 * 1024 ** 3);
const MAX_JSON_BYTES = configuredLimit(process.env.OMNIROUTE_MIGRATION_MAX_JSON_BYTES, 32 * 1024 ** 2, 32 * 1024 ** 2);

function log(message) { console.log("[REMOTE-MIGRATION] " + message); }
function authHeaders(extra = {}) {
  if (!API || !SECRET) throw new Error("Remote migration requires OMNIROUTE_MIGRATION_API_URL and OMNIROUTE_MIGRATION_SECRET.");
  return { Authorization: `Bearer ${SECRET}`, ...extra };
}
async function apiRequest(pathname, options = {}) {
  const response = await fetch(API + pathname, { ...options, headers: authHeaders(options.headers) });
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(body.error || `Migration API returned HTTP ${response.status}`);
  return body;
}
function validateJson(filePath) {
  const parsed = JSON.parse(fs.readFileSync(filePath, "utf8"));
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("JSON file is not a supported OmniRoute database export.");
  }
  for (const key of ["providerConnections", "providerNodes", "apiKeys", "combos"]) {
    if (parsed[key] !== undefined && !Array.isArray(parsed[key])) {
      throw new Error(`JSON export field ${key} must be an array.`);
    }
  }
  for (const key of ["settings", "modelAliases", "pricing", "customModels"]) {
    if (parsed[key] !== undefined && (!parsed[key] || typeof parsed[key] !== "object" || Array.isArray(parsed[key]))) {
      throw new Error(`JSON export field ${key} must be an object.`);
    }
  }
  const hasImportableRows = ["providerConnections", "providerNodes", "apiKeys"]
    .some((key) => Array.isArray(parsed[key]) && parsed[key].length > 0);
  if (!hasImportableRows) {
    throw new Error("JSON export contains no provider connections, nodes, or API keys to migrate.");
  }
}
function validateSqlite(filePath) {
  const integrity = spawnSync("sqlite3", [filePath, "PRAGMA integrity_check;"], { encoding: "utf8", timeout: 30_000 });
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
  if (!Number.isSafeInteger(claim.byteLength) || claim.byteLength < (claim.format === "sqlite" ? 4096 : 2) || claim.byteLength > (claim.format === "json" ? MAX_JSON_BYTES : MAX_BYTES)) {
    throw new Error("Migration size is outside the configured limit.");
  }
  const target = claim.format === "sqlite" ? SQLITE_PATH : claim.format === "json" ? JSON_PATH : null;
  if (!target) throw new Error("Migration format is unsupported.");
  fs.mkdirSync(DATA_DIR, { recursive: true, mode: 0o700 });
  const tempPath = path.join(DATA_DIR, `.remote-migration-${claim.id}.tmp`);
  const response = await fetch(claim.downloadUrl, { redirect: "error" });
  if (!response.ok || !response.body) throw new Error(`Could not download migration object (HTTP ${response.status}).`);
  const hash = createHash("sha256");
  let bytes = 0;
  const verifier = new Transform({
    transform(chunk, _encoding, callback) {
      bytes += chunk.length;
      if (bytes > claim.byteLength || bytes > MAX_BYTES) return callback(new Error("Migration download exceeded its declared size."));
      hash.update(chunk);
      callback(null, chunk);
    },
  });
  try {
    await pipeline(Readable.fromWeb(response.body), verifier, fs.createWriteStream(tempPath, { flags: "wx", mode: 0o600 }));
    if (bytes !== claim.byteLength || hash.digest("hex") !== claim.sha256) {
      throw new Error("Migration download failed its size or SHA-256 verification.");
    }
    if (claim.format === "sqlite") validateSqlite(tempPath);
    else validateJson(tempPath);

    if (fs.existsSync(SQLITE_PATH) || fs.existsSync(JSON_PATH)) {
      throw new Error("A local OmniRoute database appeared during restore. Refusing to overwrite it.");
    }
    const fd = fs.openSync(tempPath, "r");
    try { fs.fsyncSync(fd); } finally { fs.closeSync(fd); }
    fs.linkSync(tempPath, target);
    fs.unlinkSync(tempPath);
    try {
      const dirFd = fs.openSync(DATA_DIR, "r");
      try { fs.fsyncSync(dirFd); } finally { fs.closeSync(dirFd); }
    } catch { /* Directory fsync is not supported on every platform. */ }
    log(`Verified ${claim.format.toUpperCase()} migration ${claim.id} and installed it at ${target}.`);
  } catch (error) {
    fs.rmSync(tempPath, { force: true });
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
function startLeaseHeartbeat(migrationId) {
  let lastError = null;
  const timer = setInterval(async () => {
    try {
      await apiRequest(`/v1/migrations/${migrationId}/renew`, { method: "POST" });
      lastError = null;
    } catch (error) {
      lastError = error;
      log(`Restore lease renewal failed: ${error.message}`);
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
  const deadline = Date.now() + 5 * 60_000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) throw new Error(`OmniRoute exited before becoming healthy (code ${child.exitCode ?? child.signalCode}).`);
    try {
      const response = await fetch(HEALTH_URL, { signal: AbortSignal.timeout(2500) });
      if (response.ok) return;
    } catch { /* The server is still starting. */ }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error("OmniRoute did not pass its database health check within five minutes.");
}

async function main() {
  const hasLocalDb = fs.existsSync(SQLITE_PATH) || fs.existsSync(JSON_PATH);
  if (MIGRATION_ID && hasLocalDb) {
    try {
      const state = await apiRequest(`/v1/migrations/${MIGRATION_ID}/status`);
      if (state.state === "restoring") {
        await apiRequest(`/v1/migrations/${MIGRATION_ID}/complete`, { method: "POST" });
        log("Confirmed a previously installed migration after restart.");
      } else {
        log("A local database already exists. Remote restore was skipped to protect it.");
      }
    } catch (error) {
      log(`A local database exists; remote status check was skipped: ${error.message}`);
    }
  } else if (MIGRATION_ID) {
    const claim = await apiRequest(`/v1/migrations/${MIGRATION_ID}/claim`, { method: "POST" });
    const lease = startLeaseHeartbeat(claim.id);
    let child = null;
    try {
      await downloadAndInstall(claim);
      process.env.OMNIROUTE_SKIP_NEON_SNAPSHOT_RESTORE = "1";
      lease.assertHealthy();
      child = startServer();
      await waitForDatabaseHealth(child);
      lease.assertHealthy();
      if (claim.format === "json" && (!fs.existsSync(JSON_PATH + ".migrated") || fs.existsSync(JSON_PATH))) {
        throw new Error("OmniRoute did not complete its existing JSON-to-SQLite migration.");
      }
      await apiRequest(`/v1/migrations/${claim.id}/complete`, { method: "POST" });
      log("Database health verified. Migration marked completed.");
    } catch (error) {
      await apiRequest(`/v1/migrations/${claim.id}/fail`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ failureCode: child ? "application_not_healthy" : "download_or_validation_failed" }),
      }).catch(() => {});
      if (child) child.kill("SIGTERM");
      throw error;
    } finally {
      lease.stop();
    }
    const exitCode = await new Promise((resolve) => child.once("exit", (code, signal) => resolve(code ?? (signal ? 1 : 0))));
    process.exitCode = exitCode;
    return;
  } else if (API || SECRET) {
    log("Migration settings are incomplete or no migration ID was selected; normal startup continues.");
  }

  const child = startServer();
  const exitCode = await new Promise((resolve) => child.once("exit", (code, signal) => resolve(code ?? (signal ? 1 : 0))));
  process.exitCode = exitCode;
}
main().catch((error) => {
  console.error("[REMOTE-MIGRATION] Startup blocked:", error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
