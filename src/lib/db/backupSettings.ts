import { getDbInstance } from "./core";
import {
  DB_BACKUP_MAX_FILES_KEY,
  DB_BACKUP_RETENTION_DAYS_KEY,
  DB_BACKUP_SETTINGS_NAMESPACE,
  resolveDbBackupRetention,
} from "./backupRetention";

function setStoredDbBackupInteger(key: string, value: number, min: number): void {
  if (!Number.isInteger(value) || value < min) return;
  const db = getDbInstance();
  db.prepare("INSERT OR REPLACE INTO key_value (namespace, key, value) VALUES (?, ?, ?)")
    .run(DB_BACKUP_SETTINGS_NAMESPACE, key, JSON.stringify(value));
}

/** Persist the operator-chosen "keep latest backups" retention count. */
export function setDbBackupMaxFiles(value: number): void {
  setStoredDbBackupInteger(DB_BACKUP_MAX_FILES_KEY, value, 1);
}

/** Read the effective backup count using the same precedence as backup operations. */
export function getDbBackupMaxFiles(): number {
  return resolveDbBackupRetention(getDbInstance()).maxFiles;
}

/** Persist the operator-chosen age-based backup retention window. */
export function setDbBackupRetentionDays(value: number): void {
  setStoredDbBackupInteger(DB_BACKUP_RETENTION_DAYS_KEY, value, 0);
}

/** Read the effective backup age window using the same precedence as backup operations. */
export function getDbBackupRetentionDays(): number {
  return resolveDbBackupRetention(getDbInstance()).retentionDays;
}
