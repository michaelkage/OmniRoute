import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { summarizeBackupDirectory } from "../../../src/lib/db/backupDirectorySummary";

test("backup directory summary streams matching backup files and preserves newest-name semantics", async () => {
  const backupsDir = await mkdtemp(path.join(tmpdir(), "omniroute-backup-summary-"));
  try {
    const olderName = path.join(backupsDir, "db_2026-01-01.sqlite");
    const newestName = path.join(backupsDir, "db_2026-02-01.sqlite");
    await Promise.all([
      writeFile(olderName, "older"),
      writeFile(newestName, "newer"),
      writeFile(path.join(backupsDir, "not-a-backup.sqlite"), "ignored"),
      writeFile(path.join(backupsDir, "db_2026-03-01.sqlite.zst"), "ignored"),
    ]);

    const expectedMtime = new Date("2026-02-01T12:00:00.000Z");
    await utimes(newestName, expectedMtime, expectedMtime);

    assert.deepEqual(await summarizeBackupDirectory(backupsDir), {
      backupCount: 2,
      lastBackupAt: expectedMtime.toISOString(),
    });
  } finally {
    await rm(backupsDir, { recursive: true, force: true });
  }
});

test("backup directory summary treats a missing directory as empty", async () => {
  const missingDir = path.join(tmpdir(), `omniroute-missing-backups-${process.pid}-${Date.now()}`);
  assert.deepEqual(await summarizeBackupDirectory(missingDir), {
    backupCount: 0,
    lastBackupAt: null,
  });
});
