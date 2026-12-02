import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";

export function migrationMarkerPath(dataDir, id) {
  return path.join(dataDir, `.remote-migration-${id}.json`);
}

export async function hashFile(filePath) {
  const hash = createHash("sha256");
  let byteLength = 0;
  for await (const chunk of fs.createReadStream(filePath)) {
    byteLength += chunk.length;
    hash.update(chunk);
  }
  return { byteLength, sha256: hash.digest("hex") };
}

export async function installedMigrationMatches({ dataDir, sqlitePath, jsonPath, claim }) {
  let marker;
  try {
    marker = JSON.parse(fs.readFileSync(migrationMarkerPath(dataDir, claim.id), "utf8"));
  } catch {
    return false;
  }
  if (marker.id !== claim.id || marker.format !== claim.format ||
      marker.byteLength !== claim.byteLength || marker.sha256 !== claim.sha256) return false;

  const candidates = claim.format === "sqlite"
    ? [sqlitePath]
    : claim.format === "json"
      ? [jsonPath, jsonPath + ".migrated"]
      : [];
  for (const candidate of candidates) {
    if (!fs.existsSync(candidate)) continue;
    const actual = await hashFile(candidate);
    if (actual.byteLength === claim.byteLength && actual.sha256 === claim.sha256) return true;
  }
  return false;
}

export function writeMigrationMarker(dataDir, claim) {
  const markerPath = migrationMarkerPath(dataDir, claim.id);
  const tempMarker = markerPath + `.tmp-${process.pid}`;
  const payload = JSON.stringify({
    id: claim.id,
    format: claim.format,
    byteLength: claim.byteLength,
    sha256: claim.sha256,
  });
  const fd = fs.openSync(tempMarker, "wx", 0o600);
  try {
    fs.writeFileSync(fd, payload, "utf8");
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
  try {
    fs.linkSync(tempMarker, markerPath);
  } finally {
    fs.rmSync(tempMarker, { force: true });
  }
  const dirFd = fs.openSync(dataDir, "r");
  try { fs.fsyncSync(dirFd); } finally { fs.closeSync(dirFd); }
  return markerPath;
}

export function installFileNoReplace(tempPath, targetPath) {
  fs.linkSync(tempPath, targetPath);
  fs.unlinkSync(tempPath);
  const dirFd = fs.openSync(path.dirname(targetPath), "r");
  try { fs.fsyncSync(dirFd); } finally { fs.closeSync(dirFd); }
}
