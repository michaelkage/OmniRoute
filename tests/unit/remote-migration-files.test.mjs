import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createHash } from "node:crypto";
import {
  migrationMarkerPath,
  readMigrationMarker,
  hashFile,
  installedMigrationMatches,
  writeMigrationMarker,
  installFileNoReplace,
} from "../../scripts/neon/remote-files.mjs";

function fixture() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "omniroute-remote-files-"));
  return {
    dir,
    cleanup: () => fs.rmSync(dir, { recursive: true, force: true }),
  };
}
function claimFor(id, format, bytes) {
  return {
    id,
    format,
    byteLength: bytes.length,
    sha256: createHash("sha256").update(bytes).digest("hex"),
    claimToken: "123e4567-e89b-42d3-a456-426614174000",
  };
}

test("records and verifies an installed SQLite migration marker", async () => {
  const f = fixture();
  try {
    const bytes = Buffer.from("sqlite-migration-fixture");
    const claim = claimFor("123e4567-e89b-42d3-a456-426614174001", "sqlite", bytes);
    const temp = path.join(f.dir, "upload.tmp");
    const sqlite = path.join(f.dir, "storage.sqlite");
    const json = path.join(f.dir, "db.json");
    fs.writeFileSync(temp, bytes, { mode: 0o600 });
    writeMigrationMarker(f.dir, claim);
    installFileNoReplace(temp, sqlite);
    assert.equal(await installedMigrationMatches({ dataDir: f.dir, sqlitePath: sqlite, jsonPath: json, claim }), true);
    assert.deepEqual(await hashFile(sqlite), { byteLength: bytes.length, sha256: claim.sha256 });
    assert.equal(fs.existsSync(migrationMarkerPath(f.dir, claim.id)), true);
    assert.equal(readMigrationMarker(f.dir, claim.id)?.claimToken, claim.claimToken);
    const renewedClaim = { ...claim, claimToken: "223e4567-e89b-42d3-a456-426614174001" };
    writeMigrationMarker(f.dir, renewedClaim);
    assert.equal(readMigrationMarker(f.dir, claim.id)?.claimToken, renewedClaim.claimToken);
  } finally {
    f.cleanup();
  }
});

test("recognizes JSON after OmniRoute renames it to its preserved backup", async () => {
  const f = fixture();
  try {
    const bytes = Buffer.from('{"providerConnections":[{"id":"one"}]}');
    const claim = claimFor("123e4567-e89b-42d3-a456-426614174002", "json", bytes);
    const migrated = path.join(f.dir, "db.json.migrated");
    fs.writeFileSync(migrated, bytes, { mode: 0o600 });
    writeMigrationMarker(f.dir, claim);
    assert.equal(await installedMigrationMatches({
      dataDir: f.dir,
      sqlitePath: path.join(f.dir, "storage.sqlite"),
      jsonPath: path.join(f.dir, "db.json"),
      claim,
    }), true);
  } finally {
    f.cleanup();
  }
});

test("rejects modified files and mismatched markers", async () => {
  const f = fixture();
  try {
    const bytes = Buffer.from("original");
    const claim = claimFor("123e4567-e89b-42d3-a456-426614174003", "sqlite", bytes);
    const sqlite = path.join(f.dir, "storage.sqlite");
    fs.writeFileSync(sqlite, "modified");
    writeMigrationMarker(f.dir, claim);
    assert.equal(await installedMigrationMatches({
      dataDir: f.dir,
      sqlitePath: sqlite,
      jsonPath: path.join(f.dir, "db.json"),
      claim,
    }), false);
    assert.equal(await installedMigrationMatches({
      dataDir: f.dir,
      sqlitePath: sqlite,
      jsonPath: path.join(f.dir, "db.json"),
      claim: { ...claim, sha256: "0".repeat(64) },
    }), false);
  } finally {
    f.cleanup();
  }
});

test("rejects markers without a valid per-claim ownership token", () => {
  const f = fixture();
  try {
    const bytes = Buffer.from("sqlite-migration-fixture");
    const claim = claimFor("123e4567-e89b-42d3-a456-426614174004", "sqlite", bytes);
    assert.throws(() => writeMigrationMarker(f.dir, { ...claim, claimToken: undefined }), /Invalid remote migration claim token/);
    assert.throws(() => writeMigrationMarker(f.dir, { ...claim, claimToken: "not-a-token" }), /Invalid remote migration claim token/);
  } finally {
    f.cleanup();
  }
});

test("rejects path-traversal migration identifiers", () => {
  const f = fixture();
  try { assert.throws(() => migrationMarkerPath(f.dir, "../../outside"), /Invalid remote migration identifier/); } finally { f.cleanup(); }
});

test("atomic installation never overwrites an existing database", () => {
  const f = fixture();
  try {
    const target = path.join(f.dir, "storage.sqlite");
    const temp = path.join(f.dir, "upload.tmp");
    fs.writeFileSync(target, "existing");
    fs.writeFileSync(temp, "incoming");
    assert.throws(() => installFileNoReplace(temp, target), { code: "EEXIST" });
    assert.equal(fs.readFileSync(target, "utf8"), "existing");
    assert.equal(fs.readFileSync(temp, "utf8"), "incoming");
  } finally {
    f.cleanup();
  }
});
