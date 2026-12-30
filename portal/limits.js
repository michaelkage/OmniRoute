export const MAX_SQLITE_BYTES = 64 * 1024 ** 2;
export const MAX_JSON_BYTES = 8 * 1024 ** 2;

const SQLITE_EXTENSIONS = new Set(["db", "sqlite", "sqlite3"]);

export function validateMigrationFile(file) {
  if (!file || typeof file.name !== "string" || !Number.isSafeInteger(file.size) || file.size < 0) {
    return "Select a supported database export.";
  }

  const extension = file.name.toLowerCase().split(".").pop();
  if (extension !== "json" && !SQLITE_EXTENSIONS.has(extension)) {
    return "Choose a SQLite database (.db, .sqlite, .sqlite3) or an OmniRoute JSON export (.json).";
  }

  if (extension === "json") {
    if (file.size < 2) return "The selected file is too small to be a valid database export.";
    if (file.size > MAX_JSON_BYTES) {
      return "JSON imports are limited to 8 MiB on the Render Free memory profile. Use a SQLite export for larger databases.";
    }
    return null;
  }

  if (file.size < 4096) return "The selected file is too small to be a valid database export.";
  if (file.size > MAX_SQLITE_BYTES) {
    return "SQLite uploads are limited to 64 MiB to match the durable Neon snapshot limit.";
  }
  return null;
}
