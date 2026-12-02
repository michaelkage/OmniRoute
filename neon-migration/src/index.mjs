import { randomUUID } from "node:crypto";
import { normalizePortalOrigin } from "./config.mjs";
import { hashReadableBody } from "./stream-hash.mjs";
import { Pool } from "pg";
import { attachDatabasePool } from "@neon/functions";
import { parseTriggerDelivery } from "@neon/functions/triggers";
import {
  S3Client,
  PutObjectCommand,
  HeadObjectCommand,
  GetObjectCommand,
  DeleteObjectCommand,
  PutBucketCorsCommand,
  GetBucketCorsCommand,
} from "@aws-sdk/client-s3";
import { buildMigrationCorsConfiguration, migrationCorsAllows } from "./cors.mjs";
import { getSignedUrl } from "@aws-sdk/s3-request-presigner";
import { parsePositiveInteger, validFormat, validDigest, validId, matchesBearerSecret } from "./contracts.mjs";

const SECRET = process.env.OMNIROUTE_MIGRATION_SECRET;
const PORTAL_ORIGIN = normalizePortalOrigin(process.env.OMNIROUTE_MIGRATION_PORTAL_ORIGIN);
const BUCKET = process.env.OMNIROUTE_MIGRATION_BUCKET || "omniroute-migrations";
const MAX_BYTES = Math.min(parsePositiveInteger(process.env.OMNIROUTE_MIGRATION_MAX_BYTES, 128 * 1024 ** 2), 128 * 1024 ** 2);
const MAX_JSON_BYTES = Math.min(parsePositiveInteger(process.env.OMNIROUTE_MIGRATION_MAX_JSON_BYTES, 8 * 1024 ** 2), 8 * 1024 ** 2);
const URL_TTL_SECONDS = 3600;
const CLAIM_LEASE_SECONDS = 900;
const MIGRATION_PREFIX = "omniroute/migrations/";
const pool = new Pool({ connectionString: process.env.DATABASE_URL, max: 3, idleTimeoutMillis: 10_000 });
attachDatabasePool(pool);
const s3 = new S3Client({
  region: process.env.AWS_REGION || "us-east-2",
  endpoint: process.env.AWS_ENDPOINT_URL_S3,
  forcePathStyle: true,
  credentials: {
    accessKeyId: process.env.AWS_ACCESS_KEY_ID,
    secretAccessKey: process.env.AWS_SECRET_ACCESS_KEY,
  },
});

let schemaReady;
function json(data, status = 200, headers = {}) {
  return Response.json(data, {
    status,
    headers: { "Cache-Control": "no-store", ...headers },
  });
}
function authorized(request) {
  const header = request.headers.get("authorization") || "";
  const token = header.startsWith("Bearer ") ? header.slice(7) : "";
  return matchesBearerSecret(token, SECRET);
}
function corsHeaders(request) {
  const origin = request.headers.get("origin");
  if (!origin || !PORTAL_ORIGIN || origin !== PORTAL_ORIGIN) return {};
  return {
    "Access-Control-Allow-Origin": PORTAL_ORIGIN,
    "Access-Control-Allow-Methods": "GET,POST,OPTIONS",
    "Access-Control-Allow-Headers": "Authorization,Content-Type",
    "Access-Control-Max-Age": "600",
    Vary: "Origin",
  };
}
async function ensureSchema() {
  if (!schemaReady) {
    schemaReady = pool.query(`
      CREATE TABLE IF NOT EXISTS omniroute_migrations (
        id uuid PRIMARY KEY,
        installation_id text NOT NULL,
        object_key text NOT NULL UNIQUE,
        filename text NOT NULL,
        format text NOT NULL CHECK (format IN ('sqlite', 'json')),
        content_type text NOT NULL,
        byte_length bigint NOT NULL CHECK (byte_length > 0),
        sha256 text NOT NULL CHECK (sha256 ~ '^[a-f0-9]{64}$'),
        state text NOT NULL CHECK (state IN ('created','uploaded','ready','restoring','completed','failed')),
        created_at timestamptz NOT NULL DEFAULT now(),
        expires_at timestamptz NOT NULL,
        uploaded_at timestamptz,
        claimed_at timestamptz,
        claim_lease_until timestamptz,
        completed_at timestamptz,
        failure_code text
      );
      CREATE INDEX IF NOT EXISTS omniroute_migrations_ready_idx
        ON omniroute_migrations (installation_id, state, created_at DESC);
      CREATE INDEX IF NOT EXISTS omniroute_migrations_expiry_idx
        ON omniroute_migrations (expires_at)
    `).catch((error) => {
      schemaReady = undefined;
      throw error;
    });
  }
  await schemaReady;
}
async function findMigration(id, installationId) {
  const result = await pool.query(
    "SELECT * FROM omniroute_migrations WHERE id = $1 AND installation_id = $2",
    [id, installationId],
  );
  return result.rows[0] || null;
}
function errorResponse(error, headers = {}) {
  console.error("[omnimigrate]", error instanceof Error ? error.message : String(error));
  return json({ error: "Migration service temporarily unavailable." }, 500, headers);
}
async function cleanupExpiredMigrations() {
  await ensureSchema();
  const expired = await pool.query(`
    SELECT id, object_key
    FROM omniroute_migrations
    WHERE (
      (state IN ('created','ready') AND expires_at < now())
      OR (state='failed' AND completed_at IS NULL AND expires_at < now())
      OR (state='restoring' AND completed_at IS NULL
          AND expires_at < now() AND claim_lease_until < now())
    )
    ORDER BY expires_at ASC
    LIMIT 100
  `);
  let deleted = 0;
  for (const row of expired.rows) {
    await s3.send(new DeleteObjectCommand({ Bucket: BUCKET, Key: row.object_key }));
    const result = await pool.query(
      `DELETE FROM omniroute_migrations
       WHERE id=$1 AND object_key=$2
         AND (
           (state IN ('created','ready') AND expires_at < now())
           OR (state='failed' AND completed_at IS NULL AND expires_at < now())
           OR (state='restoring' AND completed_at IS NULL
               AND expires_at < now() AND claim_lease_until < now())
         )`,
      [row.id, row.object_key],
    );
    deleted += result.rowCount || 0;
  }
  return { scanned: expired.rowCount, deleted };
}

async function route(request) {
  if (!SECRET || !/^[a-f0-9]{64}$/i.test(SECRET) || !PORTAL_ORIGIN || !process.env.DATABASE_URL ||
      !process.env.AWS_ACCESS_KEY_ID || !process.env.AWS_SECRET_ACCESS_KEY ||
      !process.env.AWS_ENDPOINT_URL_S3) {
    return json({ error: "Migration service is not configured." }, 503);
  }

  const url = new URL(request.url);
  const path = url.pathname.replace(/\/$/, "") || "/";
  const installationId = "primary";
  await ensureSchema();

  if (request.method === "POST" && path === "/v1/admin/cleanup") {
    return json({ ok: true, ...(await cleanupExpiredMigrations()) });
  }

  if (request.method === "POST" && path === "/v1/admin/cors") {
    const configuration = buildMigrationCorsConfiguration(PORTAL_ORIGIN);
    await s3.send(new PutBucketCorsCommand({ Bucket: BUCKET, CORSConfiguration: configuration }));
    const applied = await s3.send(new GetBucketCorsCommand({ Bucket: BUCKET }));
    if (!migrationCorsAllows(applied, PORTAL_ORIGIN)) {
      throw new Error("Migration bucket CORS read-back failed validation.");
    }
    return json({ ok: true, bucket: BUCKET, origin: PORTAL_ORIGIN });
  }

  if (request.method === "POST" && path === "/v1/migrations") {
    const body = await request.json().catch(() => null);
    const format = validFormat(body?.filename);
    const minimumBytes = format === "sqlite" ? 4096 : 2;
    if (!body || !format || !Number.isSafeInteger(body.byteLength) ||
        body.byteLength < minimumBytes || body.byteLength > (format === "json" ? MAX_JSON_BYTES : MAX_BYTES) || !validDigest(body.sha256)) {
      return json({ error: "Provide a supported filename, valid size and SHA-256 checksum." }, 400);
    }
    const id = randomUUID();
    const filename = String(body.filename).split(/[\\/]/).pop().slice(0, 180);
    const contentType = format === "json" ? "application/json" : "application/octet-stream";
    const objectKey = MIGRATION_PREFIX + id + "/source";
    const expiresAt = new Date(Date.now() + 24 * 60 * 60 * 1000);
    await pool.query(
      `INSERT INTO omniroute_migrations
       (id, installation_id, object_key, filename, format, content_type, byte_length, sha256, state, expires_at)
       VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'created',$9)`,
      [id, installationId, objectKey, filename, format, contentType, body.byteLength, body.sha256.toLowerCase(), expiresAt],
    );
    const command = new PutObjectCommand({
      Bucket: BUCKET,
      Key: objectKey,
      ContentType: contentType,
      Metadata: { sha256: body.sha256.toLowerCase(), migrationid: id },
    });
    const uploadUrl = await getSignedUrl(s3, command, { expiresIn: URL_TTL_SECONDS });
    return json({
      id,
      state: "created",
      upload: {
        method: "PUT",
        url: uploadUrl,
        headers: {
          "content-type": contentType,
          "x-amz-meta-sha256": body.sha256.toLowerCase(),
          "x-amz-meta-migrationid": id,
        },
        expiresInSeconds: URL_TTL_SECONDS,
      },
    }, 201);
  }

  const purgeMatch = path.match(/^\/v1\/admin\/migrations\/([0-9a-f-]{36})\/purge$/i);
  if (request.method === "POST" && purgeMatch) {
    const id = purgeMatch[1];
    if (!validId(id)) return json({ error: "Not found." }, 404);
    const client = await pool.connect();
    try {
      await client.query("BEGIN");
      const selected = await client.query(
        "SELECT object_key, state, completed_at, claim_lease_until FROM omniroute_migrations WHERE id=$1 AND installation_id=$2 FOR UPDATE",
        [id, installationId],
      );
      const migration = selected.rows[0];
      if (!migration) {
        await client.query("ROLLBACK");
        return json({ error: "Not found." }, 404);
      }
      if (!["completed", "failed"].includes(migration.state) || migration.claim_lease_until || (migration.state === "completed" && !migration.completed_at)) {
        await client.query("ROLLBACK");
        return json({ error: "Only previously completed migrations without an active restore can be purged." }, 409);
      }
      await s3.send(new DeleteObjectCommand({ Bucket: BUCKET, Key: migration.object_key }));
      await client.query(
        "DELETE FROM omniroute_migrations WHERE id=$1 AND installation_id=$2 AND state IN ('completed','failed') AND claim_lease_until IS NULL",
        [id, installationId],
      );
      await client.query("COMMIT");
      return json({ id, state: "purged" });
    } catch (error) {
      await client.query("ROLLBACK").catch(() => {});
      throw error;
    } finally {
      client.release();
    }
  }

  const match = path.match(/^\/v1\/migrations\/([0-9a-f-]{36})(?:\/(finalize|status|claim|renew|complete|fail))?$/i);
  if (!match) return json({ error: "Not found." }, 404);
  const [, id, action] = match;
  if (!validId(id)) return json({ error: "Not found." }, 404);
  const migration = await findMigration(id, installationId);
  if (!migration) return json({ error: "Not found." }, 404);

  if (request.method === "GET" && action === "status") {
    return json({
      id: migration.id,
      filename: migration.filename,
      format: migration.format,
      byteLength: Number(migration.byte_length),
      state: migration.state,
      createdAt: migration.created_at,
      expiresAt: migration.expires_at,
      failureCode: migration.failure_code,
      sha256: migration.sha256,
      claimLeaseUntil: migration.claim_lease_until,
      completedAt: migration.completed_at,
    });
  }

  if (request.method !== "POST") return json({ error: "Method not allowed." }, 405);

  if (action === "finalize") {
    if (migration.state === "ready" || migration.state === "restoring" || migration.state === "completed") {
      return json({ id, state: migration.state });
    }
    if (migration.state !== "created" || new Date(migration.expires_at) <= new Date()) {
      return json({ error: "Migration is expired or no longer uploadable." }, 409);
    }
    const head = await s3.send(new HeadObjectCommand({ Bucket: BUCKET, Key: migration.object_key }));
    if (Number(head.ContentLength) !== Number(migration.byte_length) ||
        head.Metadata?.sha256 !== migration.sha256 ||
        head.Metadata?.migrationid !== id) {
      return json({ error: "Uploaded object does not match the declared size and checksum metadata." }, 422);
    }
    // Object metadata is supplied by the uploader and is not proof of the
    // object's contents. Stream the stored bytes through SHA-256 before
    // changing the migration to ready; never buffer a database export in RAM.
    const stored = await s3.send(new GetObjectCommand({ Bucket: BUCKET, Key: migration.object_key }));
    const actual = await hashReadableBody(stored.Body);
    if (actual.byteLength !== Number(migration.byte_length) || actual.sha256 !== migration.sha256) {
      return json({ error: "Uploaded object content failed SHA-256 verification." }, 422);
    }
    const finalized = await pool.query(
      `UPDATE omniroute_migrations SET state='ready', uploaded_at=now()
       WHERE id=$1 AND installation_id=$2 AND state='created' AND expires_at > now()
       RETURNING id`,
      [id, installationId],
    );
    if (finalized.rowCount) return json({ id, state: "ready" });
    const latest = await findMigration(id, installationId);
    if (latest && ["ready", "restoring", "completed"].includes(latest.state)) {
      return json({ id, state: latest.state });
    }
    return json({ error: "Migration expired or changed state during finalization." }, 409);
  }

  if (action === "claim") {
    const result = await pool.query(
      `UPDATE omniroute_migrations
       SET state='restoring', claimed_at=COALESCE(claimed_at, now()), failure_code=NULL,
           claim_lease_until=now() + ($2 * interval '1 second')
       WHERE id=$1 AND installation_id=$3
         AND (
           (state='completed' AND completed_at IS NOT NULL)
           OR (state='ready' AND expires_at > now())
           OR (state='failed' AND (expires_at > now() OR completed_at IS NOT NULL))
           OR (state='restoring' AND claim_lease_until < now()
               AND (expires_at > now() OR completed_at IS NOT NULL))
         )
       RETURNING * `,
      [id, CLAIM_LEASE_SECONDS, installationId],
    );
    const claimed = result.rows[0];
    if (!claimed) return json({ error: "Migration is not ready to restore." }, 409);
    const downloadUrl = await getSignedUrl(
      s3,
      new GetObjectCommand({ Bucket: BUCKET, Key: claimed.object_key }),
      { expiresIn: URL_TTL_SECONDS },
    );
    return json({
      id,
      filename: claimed.filename,
      format: claimed.format,
      byteLength: Number(claimed.byte_length),
      sha256: claimed.sha256,
      downloadUrl,
      leaseUntil: claimed.claim_lease_until,
    });
  }

  if (action === "renew") {
    const result = await pool.query(
      `UPDATE omniroute_migrations
       SET claim_lease_until=now() + ($2 * interval '1 second')
       WHERE id=$1 AND installation_id=$3 AND state='restoring' AND claim_lease_until > now()
       RETURNING claim_lease_until`,
      [id, CLAIM_LEASE_SECONDS, installationId],
    );
    if (!result.rowCount) return json({ error: "Restore lease is not active." }, 409);
    return json({ id, leaseUntil: result.rows[0].claim_lease_until });
  }

  if (action === "complete") {
    if (migration.state === "completed") return json({ id, state: "completed" });
    const result = await pool.query(
      `UPDATE omniroute_migrations SET state='completed', completed_at=now(), claim_lease_until=NULL
       WHERE id=$1 AND installation_id=$2 AND state='restoring' AND claim_lease_until > now() RETURNING id`,
      [id, installationId],
    );
    return result.rowCount ? json({ id, state: "completed" }) : json({ error: "Restore lease is not active." }, 409);
  }

  if (action === "fail") {
    const body = await request.json().catch(() => ({}));
    const allowedCodes = new Set([
      "restore_failed", "application_not_healthy", "download_or_validation_failed",
      "installed_file_mismatch", "interrupted_install",
    ]);
    const code = allowedCodes.has(body?.failureCode) ? body.failureCode : "restore_failed";
    const result = await pool.query(
      `UPDATE omniroute_migrations SET state='failed', failure_code=$2, claim_lease_until=NULL
       WHERE id=$1 AND installation_id=$3 AND state='restoring' AND claim_lease_until > now()`,
      [id, code, installationId],
    );
    if (!result.rowCount && migration.state !== "failed") {
      return json({ error: "Restore lease is not active." }, 409);
    }
    return json({ id, state: "failed" });
  }

  return json({ error: "Not found." }, 404);
}

export default {
  async fetch(request) {
    const headers = corsHeaders(request);
    const url = new URL(request.url);
    if (request.method === "POST" && url.pathname.replace(/\/$/, "") === "/internal/cleanup") {
      const parsed = await parseTriggerDelivery(request);
      if (!parsed.ok || parsed.invocation.type !== "schedule" ||
          parsed.invocation.trigger.name !== "hourly-migration-cleanup") {
        return json({ error: "Unauthorized trigger delivery." }, 401);
      }
      try {
        return json({ ok: true, ...(await cleanupExpiredMigrations()) });
      } catch (error) {
        return errorResponse(error);
      }
    }
    if (request.method === "OPTIONS") {
      if (!headers["Access-Control-Allow-Origin"]) return new Response(null, { status: 403 });
      return new Response(null, { status: 204, headers });
    }
    if (!SECRET || !/^[a-f0-9]{64}$/i.test(SECRET)) {
      return json({ error: "Migration service secret is not configured correctly." }, 503, headers);
    }
    if (!authorized(request)) return json({ error: "Unauthorized." }, 401, headers);
    try {
      const response = await route(request);
      const merged = new Headers(response.headers);
      for (const [key, value] of Object.entries(headers)) merged.set(key, value);
      return new Response(response.body, { status: response.status, headers: merged });
    } catch (error) {
      return errorResponse(error, headers);
    }
  },
};
