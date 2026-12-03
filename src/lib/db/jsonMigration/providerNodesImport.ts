/**
 * Restore provider-node configuration from a JSON settings export.
 * All current schema columns carried by the export are mapped dynamically.
 */
import type { SqliteAdapter } from "../adapters/types";
import { mapBackupRecordToColumns, selectExistingRow, upsertColumns } from "./columnUpsert";

type JsonRecord = Record<string, unknown>;

export function importProviderNodeRecord(
  db: SqliteAdapter,
  columns: string[],
  node: JsonRecord,
): void {
  const existing = selectExistingRow(db, "provider_nodes", node.id);
  const values = mapBackupRecordToColumns(node, columns);
  if (!existing) {
    const now = new Date().toISOString();
    if (values.created_at == null) values.created_at = now;
    if (values.updated_at == null) values.updated_at = now;
  }
  upsertColumns(db, "provider_nodes", values, existing !== undefined);
}
