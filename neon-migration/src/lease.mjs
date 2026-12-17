import { randomUUID } from "node:crypto";
import { validId } from "./contracts.mjs";

export async function claimMigrationLease(pool, { id, installationId, leaseSeconds }) {
  const claimToken = randomUUID();
  const result = await pool.query(
    `UPDATE omniroute_migrations
     SET state='restoring', claimed_at=COALESCE(claimed_at, now()), failure_code=NULL,
         claim_token=$2, claim_lease_until=now() + ($3 * interval '1 second')
     WHERE id=$1 AND installation_id=$4
       AND (
         (state='completed' AND completed_at IS NOT NULL)
         OR (state='ready' AND expires_at > now())
         OR (state='failed' AND (expires_at > now() OR completed_at IS NOT NULL))
         OR (state='restoring' AND claim_lease_until < now()
             AND (expires_at > now() OR completed_at IS NOT NULL))
       )
     RETURNING *`,
    [id, claimToken, leaseSeconds, installationId],
  );
  return result.rows[0] || null;
}

export async function renewMigrationLease(pool, { id, installationId, claimToken, leaseSeconds }) {
  if (!validId(claimToken)) return null;
  const result = await pool.query(
    `UPDATE omniroute_migrations
     SET claim_lease_until=now() + ($3 * interval '1 second')
     WHERE id=$1 AND claim_token=$2 AND installation_id=$4
       AND state='restoring' AND claim_lease_until > now()
     RETURNING claim_lease_until`,
    [id, claimToken, leaseSeconds, installationId],
  );
  return result.rows[0] || null;
}

export async function completeMigrationLease(pool, { id, installationId, claimToken }) {
  if (!validId(claimToken)) return false;
  const result = await pool.query(
    `UPDATE omniroute_migrations
     SET state='completed', completed_at=now(), claim_lease_until=NULL, claim_token=NULL
     WHERE id=$1 AND claim_token=$3 AND installation_id=$2
       AND state='restoring' AND claim_lease_until > now()
     RETURNING id`,
    [id, installationId, claimToken],
  );
  return Boolean(result.rowCount);
}

export async function failMigrationLease(pool, { id, installationId, claimToken, failureCode }) {
  if (!validId(claimToken)) return false;
  const result = await pool.query(
    `UPDATE omniroute_migrations
     SET state='failed', failure_code=$4, claim_lease_until=NULL, claim_token=NULL
     WHERE id=$1 AND installation_id=$2 AND claim_token=$3
       AND state='restoring' AND claim_lease_until > now()
     RETURNING id`,
    [id, installationId, claimToken, failureCode],
  );
  return Boolean(result.rowCount);
}
