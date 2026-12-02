#!/usr/bin/env node
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { Readable, Transform, Writable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createGzip, createGunzip } from "node:zlib";
import { pathToFileURL } from "node:url";
import { formatBytes, logOps } from "./ops-logger.mjs";

const TABLE = "omniroute_sqlite_snapshots";
const HARD_MAX_SNAPSHOT_BYTES = 64 * 1024 * 1024;
const DEFAULT_MAX_SNAPSHOT_BYTES = 16 * 1024 * 1024;
const MAX_BUFFER = HARD_MAX_SNAPSHOT_BYTES * 2;
const log = (event, level = "info", details = {}) => logOps("NEON-PERSISTENCE", event, details, level);

export function parseRetention(value) {
  const parsed = Number(value);
  if (!Number.isInteger(parsed)) return 12;
  return Math.min(100, Math.max(1, parsed));
}

export function parseInterval(value) {
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed <= 0) return 300000;
  return Math.max(60000, Math.floor(parsed));
}

export function parseMaxSnapshotBytes(value) {
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed <= 0) return DEFAULT_MAX_SNAPSHOT_BYTES;
  return Math.min(HARD_MAX_SNAPSHOT_BYTES, Math.max(1024 * 1024, parsed));
}

export function assertSnapshotSize(filePath, maxBytes = parseMaxSnapshotBytes(process.env.OMNIROUTE_NEON_MAX_SNAPSHOT_BYTES)) {
  const size = fs.statSync(filePath).size;
  if (size > maxBytes) {
    throw new Error(
      "SQLite database is " + size + " bytes, exceeding the configured Neon snapshot limit of " +
      maxBytes + " bytes. Snapshot was refused to protect the host memory budget; increase " +
      "OMNIROUTE_NEON_MAX_SNAPSHOT_BYTES only after measuring peak RSS, or use durable storage."
    );
  }
  return size;
}

export function parsePostgresConnection(connectionString) {
  if (!connectionString || !connectionString.trim()) throw new Error("DATABASE_URL is required.");
  let url;
  try { url = new URL(connectionString); }
  catch { throw new Error("DATABASE_URL is not a valid PostgreSQL connection URL."); }
  if (url.protocol !== "postgres:" && url.protocol !== "postgresql:") {
    throw new Error("DATABASE_URL must use postgres:// or postgresql://.");
  }
  if (!url.hostname || !url.username || !url.pathname || url.pathname === "/") {
    throw new Error("DATABASE_URL must include a host, username and database name.");
  }
  return {
    PGHOST: url.hostname,
    PGPORT: url.port || "5432",
    PGUSER: decodeURIComponent(url.username),
    PGPASSWORD: decodeURIComponent(url.password),
    PGDATABASE: decodeURIComponent(url.pathname.slice(1)),
    PGSSLMODE: url.searchParams.get("sslmode") || "require",
    ...(url.searchParams.get("channel_binding") ? { PGCHANNELBINDING: url.searchParams.get("channel_binding") } : {}),
    PGCONNECT_TIMEOUT: "15",
    PGAPPNAME: "omniroute-neon-persistence"
  };
}

function resolveDefaultDataDir() {
  const home = os.homedir();
  const legacy = path.join(home, ".omniroute");
  let platformDir = null;
  if (process.platform === "win32") {
    platformDir = path.join(process.env.APPDATA || path.join(home, "AppData", "Roaming"), "omniroute");
  } else if (process.env.XDG_CONFIG_HOME?.trim()) {
    platformDir = path.join(path.resolve(process.env.XDG_CONFIG_HOME), "omniroute");
  }
  if (!platformDir) return legacy;
  const legacyExists = fs.existsSync(legacy) && fs.statSync(legacy).isDirectory();
  const legacyHasDb = fs.existsSync(path.join(legacy, "storage.sqlite"));
  const platformHasDb = fs.existsSync(path.join(platformDir, "storage.sqlite"));
  if (legacyExists && !(platformHasDb && !legacyHasDb)) return legacy;
  return platformDir;
}

const DATA_DIR = path.resolve(process.env.DATA_DIR?.trim() || resolveDefaultDataDir());
const SQLITE_FILE = path.join(DATA_DIR, "storage.sqlite");
const DATABASE_URL = process.env.DATABASE_URL?.trim();
const RETENTION = parseRetention(process.env.OMNIROUTE_NEON_SNAPSHOT_RETENTION);
const MAX_SNAPSHOT_BYTES = parseMaxSnapshotBytes(process.env.OMNIROUTE_NEON_MAX_SNAPSHOT_BYTES);

function command(name, args, options = {}) {
  const result = spawnSync(name, args, {
    encoding: "utf8",
    stdio: [options.input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
    input: options.input,
    maxBuffer: MAX_BUFFER,
    ...options
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const stderr = String(result.stderr || "").trim();
    throw new Error(name + " failed (" + result.status + "): " + (stderr || "unknown error"));
  }
  return String(result.stdout || "");
}

function assertEnabled() {
  if (process.env.OMNIROUTE_NEON_PERSISTENCE !== "1") {
    throw new Error("Set OMNIROUTE_NEON_PERSISTENCE=1 to enable Neon persistence.");
  }
  if (!DATABASE_URL) throw new Error("DATABASE_URL is required when Neon persistence is enabled.");
  parsePostgresConnection(DATABASE_URL);
}

function assertTooling() {
  command("psql", ["--version"]);
  command("sqlite3", ["--version"]);
}

function postgresEnv() {
  return { ...process.env, ...parsePostgresConnection(DATABASE_URL) };
}

function psql(args, input) {
  return command("psql", ["-v", "ON_ERROR_STOP=1", "-X", "-w", ...args],
    input === undefined ? { env: postgresEnv() } : { input, env: postgresEnv() });
}

function ensureTable() {
  psql(["-c", "CREATE TABLE IF NOT EXISTS " + TABLE + " (id BIGSERIAL PRIMARY KEY, created_at TIMESTAMPTZ NOT NULL DEFAULT now(), payload TEXT NOT NULL); CREATE INDEX IF NOT EXISTS " + TABLE + "_created_at_idx ON " + TABLE + "(created_at DESC, id DESC);"]);
}

function cleanupSnapshots() {
  psql(["-c", "DELETE FROM " + TABLE + " WHERE id NOT IN (SELECT id FROM " + TABLE + " ORDER BY created_at DESC, id DESC LIMIT " + RETENTION + ");"]);
}

function createSqliteBackup() {
  fs.mkdirSync(DATA_DIR, { recursive: true, mode: 0o700 });
  if (!fs.existsSync(SQLITE_FILE)) throw new Error("SQLite database does not exist: " + SQLITE_FILE);
  const temp = path.join(DATA_DIR, ".neon-snapshot-" + process.pid + "-" + Date.now() + ".sqlite");
  try {
    command("sqlite3", [SQLITE_FILE, ".backup '" + temp.replaceAll("'", "''") + "'"]);
    fs.chmodSync(temp, 0o600);
    assertSnapshotSize(temp, MAX_SNAPSHOT_BYTES);
    return temp;
  } catch (error) {
    fs.rmSync(temp, { force: true });
    throw error;
  }
}

function captureTail(stream, limit = 64 * 1024) {
  let value = "";
  stream.on("data", (chunk) => {
    value = (value + chunk.toString("utf8")).slice(-limit);
  });
  return () => value.trim();
}

/** Base64 encoder that retains at most two bytes between chunks. */
export function createBase64Encoder() {
  let carry = Buffer.alloc(0);
  return new Transform({
    transform(chunk, _encoding, callback) {
      const input = carry.length ? Buffer.concat([carry, chunk]) : chunk;
      const completeLength = input.length - (input.length % 3);
      if (completeLength > 0) this.push(input.subarray(0, completeLength).toString("base64"));
      carry = Buffer.from(input.subarray(completeLength));
      callback();
    },
    flush(callback) {
      if (carry.length) this.push(carry.toString("base64"));
      carry = Buffer.alloc(0);
      callback();
    },
  });
}

function waitForChild(child, label, getStderr) {
  return new Promise((resolve, reject) => {
    child.once("error", reject);
    child.once("close", (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(getStderr() || label + " exited with " + (signal || code)));
    });
  });
}

/**
 * Stream sqlite3's SQL dump through gzip + base64 directly into psql's COPY stdin.
 * Memory use is bounded by stream high-water marks rather than database size.
 */
async function uploadSnapshotDump(sqliteFile) {
  const dump = spawn("sqlite3", [sqliteFile, ".dump"], { stdio: ["ignore", "pipe", "pipe"] });
  const postgres = spawn("psql", [
    "-v", "ON_ERROR_STOP=1", "-X", "-w",
    "-c", "BEGIN",
    "-c", "\\copy " + TABLE + "(payload) FROM STDIN",
    "-c", "COMMIT",
  ], { env: postgresEnv(), stdio: ["pipe", "pipe", "pipe"] });

  const dumpError = captureTail(dump.stderr);
  const postgresError = captureTail(postgres.stderr);
  captureTail(postgres.stdout);
  const dumpDone = waitForChild(dump, "sqlite3 dump", dumpError);
  const postgresDone = waitForChild(postgres, "psql COPY", postgresError);
  // Attach rejection observers immediately; pipeline/final below still awaits both.
  void dumpDone.catch(() => {});
  void postgresDone.catch(() => {});

  let encodedBytes = 0;
  let destination;
  let inputFailure;
  let finalizingCopy = false;

  const failDestination = (error) => {
    inputFailure = error;
    if (destination && !destination.destroyed) destination.destroy(error);
  };
  const onInputError = (error) => failDestination(error);
  const onInputClose = () => {
    if (!finalizingCopy) {
      failDestination(new Error("PostgreSQL COPY input closed unexpectedly."));
    }
  };

  // Keep listeners attached for the entire COPY lifecycle. A child can close stdin
  // asynchronously after write() returns true; per-write listeners miss that race.
  postgres.stdin.on("error", onInputError);
  postgres.stdin.on("close", onInputClose);

  const meter = new Transform({
    transform(chunk, _encoding, callback) {
      encodedBytes += chunk.length;
      callback(null, chunk);
    },
  });

  destination = new Writable({
    write(chunk, _encoding, callback) {
      if (inputFailure) {
        callback(inputFailure);
        return;
      }
      if (postgres.stdin.destroyed || postgres.stdin.writableEnded) {
        callback(new Error("PostgreSQL COPY input closed before the snapshot finished."));
        return;
      }
      // Writable's per-chunk callback provides backpressure and propagates EPIPE.
      postgres.stdin.write(chunk, (error) => {
        callback(error || inputFailure || undefined);
      });
    },
    final(callback) {
      // Do not terminate COPY (and therefore do not commit the row) until sqlite3
      // has confirmed that the complete dump was produced successfully.
      dumpDone.then(
        () => {
          if (inputFailure) {
            callback(inputFailure);
            return;
          }
          finalizingCopy = true;
          postgres.stdin.end("\n\\.\n", (error) => callback(error || inputFailure || undefined));
        },
        (error) => {
          // Closing COPY stdin can be interpreted as clean EOF by psql. Kill the
          // client first so PostgreSQL observes a broken connection and rolls back
          // the still-open transaction instead of committing a truncated dump.
          postgres.kill("SIGKILL");
          postgres.stdin.destroy();
          callback(error);
        }
      );
    },
    destroy(error, callback) {
      // The pipeline owns the error; close stdin without emitting a second one.
      if (!postgres.stdin.destroyed) postgres.stdin.destroy();
      callback(error);
    },
  });

  const timeout = setTimeout(() => {
    dump.kill("SIGTERM");
    postgres.kill("SIGTERM");
  }, 110_000);
  timeout.unref?.();

  try {
    await pipeline(dump.stdout, createGzip({ level: 6 }), createBase64Encoder(), meter, destination);
    await Promise.all([dumpDone, postgresDone]);
    if (encodedBytes === 0) throw new Error("SQLite dump was empty; refusing to upload an empty snapshot.");
    return encodedBytes;
  } catch (error) {
    dump.kill("SIGTERM");
    postgres.kill("SIGTERM");
    if (!postgres.stdin.destroyed) postgres.stdin.destroy();
    await Promise.allSettled([dumpDone, postgresDone]);
    throw error;
  } finally {
    postgres.stdin.removeListener("error", onInputError);
    postgres.stdin.removeListener("close", onInputClose);
    clearTimeout(timeout);
  }
}
async function snapshot() {
  const startedAt = Date.now();
  log("snapshot.begin", "progress", { dataDir: DATA_DIR, maxSnapshotBytes: MAX_SNAPSHOT_BYTES, maxSnapshotSize: formatBytes(MAX_SNAPSHOT_BYTES), retention: RETENTION });
  assertEnabled();
  assertTooling();
  ensureTable();
  let temp;
  try {
    temp = createSqliteBackup();
    const sqliteBytes = fs.statSync(temp).size;
    log("snapshot.sqlite.backup.ready", "success", { sqliteBytes, sqliteSize: formatBytes(sqliteBytes) });
    const encodedBytes = await uploadSnapshotDump(temp);
    log("snapshot.upload.complete", "success", { encodedBytes, encodedSize: formatBytes(encodedBytes) });
    cleanupSnapshots();
    log("snapshot.complete", "success", { durationMs: Date.now() - startedAt, sqliteSize: formatBytes(sqliteBytes), compressedPayload: formatBytes(encodedBytes), retention: RETENTION });
  } finally {
    if (temp) fs.rmSync(temp, { force: true });
  }
}


function fsyncFile(filePath) {
  const fd = fs.openSync(filePath, "r+");
  try { fs.fsyncSync(fd); } finally { fs.closeSync(fd); }
}

/** Return a readable containing the first chunk and the remaining stream, or null for EOF. */
export async function nonEmptyReadable(readable) {
  const iterator = readable[Symbol.asyncIterator]();
  const first = await iterator.next();
  if (first.done) return null;
  return Readable.from((async function* () {
    yield first.value;
    while (true) {
      const next = await iterator.next();
      if (next.done) return;
      yield next.value;
    }
  })());
}

/** Decode a streamed base64 COPY result without buffering the stored payload. */
export function createBase64Decoder() {
  let carry = "";
  return new Transform({
    transform(chunk, _encoding, callback) {
      const input = carry + chunk.toString("ascii").replace(/\s+/g, "");
      const completeLength = input.length - (input.length % 4);
      if (completeLength) this.push(Buffer.from(input.slice(0, completeLength), "base64"));
      carry = input.slice(completeLength);
      callback();
    },
    flush(callback) {
      if (carry.length) this.push(Buffer.from(carry, "base64"));
      carry = "";
      callback();
    },
  });
}

async function restore() {
  const startedAt = Date.now();
  log("restore.begin", "progress", { dataDir: DATA_DIR, maxExpandedBytes: formatBytes(256 * 1024 * 1024), maxSnapshotBytes: formatBytes(MAX_SNAPSHOT_BYTES) });
  assertEnabled();
  assertTooling();
  const LEGACY_JSON_FILE = path.join(DATA_DIR, "db.json");
  if (fs.existsSync(LEGACY_JSON_FILE)) {
    log("restore.skipped.legacy-json-present", "warn", { reason: "existing db.json must be migrated by OmniRoute" });
    return false;
  }
  if (fs.existsSync(SQLITE_FILE)) {
    log("restore.skipped.local-sqlite-present", "info");
    return false;
  }
  for (const suffix of ["-wal", "-shm"]) {
    if (fs.existsSync(SQLITE_FILE + suffix)) {
      throw new Error("Found " + SQLITE_FILE + suffix + " without the main database. Inspect the SQLite sidecar before restoring.");
    }
  }
  ensureTable();
  fs.mkdirSync(DATA_DIR, { recursive: true, mode: 0o700 });
  const stamp = process.pid + "-" + Date.now();
  const dumpFile = path.join(DATA_DIR, ".neon-restore-" + stamp + ".sql");
  const tempDb = path.join(DATA_DIR, ".neon-restore-" + stamp + ".sqlite");
  const postgres = spawn("psql", [
    "-v", "ON_ERROR_STOP=1", "-X", "-w", "-q",
    "-c", "COPY (SELECT payload FROM " + TABLE + " ORDER BY created_at DESC, id DESC LIMIT 1) TO STDOUT",
  ], { env: postgresEnv(), stdio: ["ignore", "pipe", "pipe"] });
  const postgresError = captureTail(postgres.stderr);
  const postgresDone = waitForChild(postgres, "Neon snapshot download", postgresError);
  void postgresDone.catch(() => {});

  try {
    let expandedBytes = 0;
    const expansionGuard = new Transform({
      transform(chunk, _encoding, callback) {
        expandedBytes += chunk.length;
        if (expandedBytes > 256 * 1024 * 1024) {
          callback(new Error("Neon snapshot expands beyond the 256 MiB restore safety limit."));
          return;
        }
        callback(null, chunk);
      },
    });
    const snapshotStream = await nonEmptyReadable(postgres.stdout);
    if (!snapshotStream) {
      await postgresDone;
      log("restore.no-snapshot", "info", { durationMs: Date.now() - startedAt, action: "allow-first-time-sqlite-initialization" });
      return false;
    }
    log("restore.snapshot.stream.received", "progress");
    await pipeline(
      snapshotStream,
      createBase64Decoder(),
      createGunzip(),
      expansionGuard,
      fs.createWriteStream(dumpFile, { flags: "wx", mode: 0o600 })
    );
    await postgresDone;
    log("restore.snapshot.decompressed", "success", { expandedBytes, expandedSize: formatBytes(expandedBytes), durationMs: Date.now() - startedAt });

    if (expandedBytes === 0) {
      log("restore.no-snapshot", "info", { durationMs: Date.now() - startedAt, action: "allow-first-time-sqlite-initialization" });
      return false;
    }

    const sqlite = spawn("sqlite3", [tempDb], { stdio: ["pipe", "ignore", "pipe"] });
    const sqliteError = captureTail(sqlite.stderr);
    const sqliteDone = waitForChild(sqlite, "SQLite restore", sqliteError);
    void sqliteDone.catch(() => {});
    try {
      await pipeline(fs.createReadStream(dumpFile), sqlite.stdin);
      await sqliteDone;
    } catch (error) {
      sqlite.kill("SIGTERM");
      await Promise.allSettled([sqliteDone]);
      throw error;
    }

    log("restore.sqlite.integrity.begin", "progress", { databaseSize: formatBytes(fs.statSync(tempDb).size) });
    const integrity = command("sqlite3", [tempDb, "PRAGMA integrity_check;"]).trim();
    if (integrity !== "ok") throw new Error("Restored SQLite integrity check failed: " + integrity.slice(0, 500));
    assertSnapshotSize(tempDb, MAX_SNAPSHOT_BYTES);
    log("restore.sqlite.integrity.passed", "success", { databaseSize: formatBytes(fs.statSync(tempDb).size) });
    fs.chmodSync(tempDb, 0o600);
    fsyncFile(tempDb);
    try {
      fs.linkSync(tempDb, SQLITE_FILE);
    } catch (error) {
      if (error?.code === "EEXIST") {
        log("restore.race.local-database-won", "warn", { action: "preserved-existing-database" });
        return false;
      }
      throw error;
    }
    fsyncFile(SQLITE_FILE);
    log("restore.complete", "success", { durationMs: Date.now() - startedAt, databaseSize: formatBytes(fs.statSync(SQLITE_FILE).size) });
    return true;
  } finally {
    if (postgres.exitCode === null && postgres.signalCode === null) postgres.kill("SIGTERM");
    fs.rmSync(dumpFile, { force: true });
    fs.rmSync(tempDb, { force: true });
    for (const suffix of ["-wal", "-shm", "-journal"]) {
      fs.rmSync(tempDb + suffix, { force: true });
    }
  }
}
export async function runCli(commandName = process.argv[2] || "snapshot") {
  assertEnabled();
  if (commandName === "ensure") {
    assertTooling();
    ensureTable();
    log("snapshot.table.ready", "success", { table: TABLE });
  } else if (commandName === "snapshot") await snapshot();
  else if (commandName === "restore") await restore();
  else throw new Error("Unknown command: " + commandName);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try { await runCli(); }
  catch (error) {
    log("operation.failed", "error", { command: process.argv[2] || "snapshot", error: error instanceof Error ? error.message : String(error), stack: error instanceof Error ? error.stack : undefined });
    process.exitCode = 1;
  }
}
