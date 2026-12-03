import { opendir, stat } from "node:fs/promises";
import path from "node:path";

export type BackupDirectorySummary = {
  backupCount: number;
  lastBackupAt: string | null;
};

/**
 * Summarize the published SQLite backups without materializing and sorting the
 * entire directory listing. Storage settings can be opened on installations
 * with thousands of historical backups; streaming avoids an avoidable array
 * allocation and O(n log n) sort on the request-serving process.
 *
 * The lexicographically newest filename is intentionally used to preserve the
 * previous API's selection semantics.
 */
export async function summarizeBackupDirectory(
  backupsDir: string
): Promise<BackupDirectorySummary> {
  let backupCount = 0;
  let latestName: string | null = null;

  try {
    const directory = await opendir(backupsDir);
    for await (const entry of directory) {
      if (!entry.name.startsWith("db_") || !entry.name.endsWith(".sqlite")) continue;
      backupCount += 1;
      if (latestName === null || entry.name > latestName) {
        latestName = entry.name;
      }
    }

    if (latestName === null) {
      return { backupCount, lastBackupAt: null };
    }

    const latestStat = await stat(path.join(backupsDir, latestName));
    return {
      backupCount,
      lastBackupAt: latestStat.mtime.toISOString(),
    };
  } catch {
    return { backupCount: 0, lastBackupAt: null };
  }
}
