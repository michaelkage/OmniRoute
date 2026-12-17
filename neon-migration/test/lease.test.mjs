import test from "node:test";
import assert from "node:assert/strict";

import {
  claimMigrationLease,
  renewMigrationLease,
  completeMigrationLease,
  failMigrationLease,
} from "../src/lease.mjs";

const migrationId = "9a1f7e70-1b2a-4b2c-9c13-5a3c2b1a0f11";
const installationId = "primary";

test("claimMigrationLease assigns a unique ownership token in the atomic claim update", async () => {
  let captured;
  const pool = {
    async query(sql, params) {
      captured = { sql, params };
      return { rows: [{ id: migrationId, claim_token: params[1], state: "restoring" }] };
    },
  };

  const claim = await claimMigrationLease(pool, { id: migrationId, installationId, leaseSeconds: 900 });

  assert.equal(claim.id, migrationId);
  assert.match(claim.claim_token, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  assert.match(captured.sql, /claim_token=\$2/);
  assert.match(captured.sql, /claim_lease_until < now\(\)/);
  assert.deepEqual([captured.params[0], captured.params[2], captured.params[3]], [migrationId, 900, installationId]);
});

test("concurrent claim attempts cannot both receive ownership", async () => {
  let owner = null;
  const pool = {
    async query(_sql, params) {
      if (owner) return { rows: [] };
      owner = params[1];
      return { rows: [{ id: migrationId, claim_token: owner }] };
    },
  };

  const [first, second] = await Promise.all([
    claimMigrationLease(pool, { id: migrationId, installationId, leaseSeconds: 900 }),
    claimMigrationLease(pool, { id: migrationId, installationId, leaseSeconds: 900 }),
  ]);

  assert.equal(Number(Boolean(first)) + Number(Boolean(second)), 1);
  assert.equal((first || second).claim_token, owner);
});

test("renewMigrationLease requires and matches the current claim token", async () => {
  let captured;
  const pool = {
    async query(sql, params) {
      captured = { sql, params };
      return { rows: [{ claim_lease_until: "2026-12-02T20:00:00.000Z" }] };
    },
  };

  const renewed = await renewMigrationLease(pool, {
    id: migrationId,
    installationId,
    claimToken: "2b7a9c2d-3d34-4f0b-8f2a-9b9f2e5c6d71",
    leaseSeconds: 900,
  });

  assert.ok(renewed);
  assert.match(captured.sql, /claim_token=\$2/);
  assert.deepEqual([captured.params[0], captured.params[3]], [migrationId, installationId]);
  const callsBeforeInvalid = captured;
  assert.equal(await renewMigrationLease(pool, {
    id: migrationId, installationId, claimToken: "not-a-token", leaseSeconds: 900,
  }), null);
  assert.equal(captured, callsBeforeInvalid);
});

test("complete and fail are fenced by claim token and clear ownership atomically", async () => {
  const calls = [];
  const pool = {
    async query(sql, params) {
      calls.push({ sql, params });
      return { rowCount: 1, rows: [{ id: migrationId }] };
    },
  };
  const claimToken = "2b7a9c2d-3d34-4f0b-8f2a-9b9f2e5c6d71";

  assert.equal(await completeMigrationLease(pool, { id: migrationId, installationId, claimToken }), true);
  assert.equal(await failMigrationLease(pool, {
    id: migrationId, installationId, claimToken, failureCode: "restore_failed",
  }), true);

  assert.equal(calls.length, 2);
  for (const call of calls) {
    assert.match(call.sql, /claim_token=\$3/);
    assert.match(call.sql, /claim_token=NULL/);
    assert.match(call.sql, /claim_lease_until > now\(\)/);
  }
});
