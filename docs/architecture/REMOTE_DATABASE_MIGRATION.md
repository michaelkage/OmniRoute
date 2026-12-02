---
title: "Remote Database Migration Architecture"
version: 3.8.55
lastUpdated: 2026-12-02
---

# Remote database migration architecture

Status: implementation in progress. Authentication-provider integration is explicitly paused for the first release.

## Goals

- Let the operator stage an existing OmniRoute database before a Render instance boots.
- Keep database bytes out of GitHub Pages and stream them between the browser, private Neon Object Storage, and Render.
- Preserve both supported formats: SQLite (.db, .sqlite, .sqlite3) and OmniRoute JSON exports.
- Restrict the first release to one owner and one OmniRoute installation using a high-entropy migration secret.
- Keep the current SQLite runtime and Neon snapshot/restore mechanism. Object Storage is bootstrap transport, not a database-engine migration.

## Architecture decision

Use a static GitHub Pages portal, a Neon Function migration API, a dedicated private Neon Object Storage bucket named `omniroute-migrations`, and an opt-in Render bootstrap wrapper. The existing `uploads` bucket and its CORS policy remain untouched.

The API is the only component allowed to create migration records and mint presigned URLs. The portal uploads directly to the exact object using a one-hour presigned PUT URL. Render claims a ready migration and downloads it using a one-hour presigned GET URL. Neither the portal nor Render receives long-lived S3 credentials.

The Neon Function uses its branch-injected Postgres and Object Storage credentials. The function config is isolated under neon-migration/ so it can be deployed independently from the OmniRoute application. It declares the existing `omniroute-migrations` bucket as private.

## First-release ownership model

External identity is out of scope for this release. There are no Neon Auth, Supabase Auth, OAuth, account-linking, team, or multi-tenant adapters.

The migration service exposes one logical installation, primary. A random high-entropy secret is configured as OMNIROUTE_MIGRATION_SECRET on the Neon Function and Render. The operator enters the same secret into the portal at runtime. The portal keeps it only in page memory and sends it over HTTPS in the Authorization header. It is never embedded in the static assets, query strings, browser storage, logs, or API responses.

The API compares the supplied bearer token to the configured secret using a constant-time comparison. The secret must be unique to this OmniRoute installation and must not be reused by another deployment. Rotate it by updating both services and redeploying.

This is deliberately a single-owner trust boundary, not a reusable public multi-user service. Provider-neutral account identities can be added later without changing object keys or the migration state machine.

## Formats and validation

- SQLite: accept .db, .sqlite, and .sqlite3. Render verifies byte length and SHA-256, runs PRAGMA integrity_check, and checks the required OmniRoute tables before installation.
- JSON: accept .json up to 8 MiB on the Render Free profile. The existing legacy importer parses the entire document in memory, so larger JSON exports are rejected and should be exported as SQLite when the result is at most 128 MiB; larger files are outside the first Render Free profile. Render verifies byte length and SHA-256, performs a bounded top-level-object envelope check, and stages it as DATA_DIR/db.json. The existing application importer validates the export envelope and restores settings, provider connections/nodes, combos, API keys, teams, billing-team history, and optional usage/domain history during boot. The wrapper only marks the migration complete after db.json has been renamed to db.json.migrated. OmniRoute's existing startup migration converts that file into SQLite and preserves the original as db.json.migrated.

The portal computes SHA-256 incrementally from the File stream; it does not load the complete database into browser memory. The API verifies uploaded object length and signed metadata at finalize. Presigned upload and download URLs expire after one hour. The Render bootstrap independently verifies the actual downloaded bytes. A browser-supplied checksum is only a declaration until Render has verified the downloaded object.

The object is stored unchanged. SQLite and JSON are never confused, and JSON is never passed to sqlite3.

## Upload protocol

1. The operator enters the trusted Neon Function URL and migration secret in the portal and selects a supported file.
2. The portal computes SHA-256 incrementally and calls POST /v1/migrations with filename, byte length, and checksum.
3. The API enforces the configured size cap, creates a random migration ID and object key, persists metadata, and returns a one-hour presigned PUT URL with signed content and metadata headers.
4. The browser uploads directly to the private bucket.
5. The portal calls POST /v1/migrations/:id/finalize. The API verifies object length and signed metadata, then marks the migration ready.
6. The portal displays the migration ID. The operator explicitly configures that ID on the intended Render service.

An hourly Neon Function trigger removes abandoned objects and metadata after 24 hours. Completed source objects and metadata are retained indefinitely so Render can recover after any ephemeral filesystem reset. An authenticated purge endpoint is available, but use it only after verifying an independent backup. Neon snapshots remain an additional recovery path, not the condition for deleting the source object. The trigger deletes abandoned objects explicitly because Neon Object Storage lifecycle rules are not enforced.

The current portal and API are scoped to the exact configured Pages origin. Object Storage CORS must be verified/configured for that origin and the signed headers on a disposable branch before the portal is published.

## Render bootstrap and restore

Remote restore is opt-in. It runs only when OMNIROUTE_REMOTE_MIGRATION_ID is configured. If DATA_DIR/storage.sqlite or DATA_DIR/db.json already exists without a matching durable migration marker, the wrapper skips restore and never overwrites it. A matching marker lets the wrapper verify and resume the same interrupted migration without treating an unrelated local database as replaceable.

Otherwise, the wrapper asks the API to claim the selected migration. The API atomically transitions a ready/failed migration, a completed migration still while its source object is retained, or an expired restore lease to restoring with a 15-minute lease and returns a one-hour presigned GET URL. Render streams the object to a mode-0600 temporary file, enforces the byte limit, verifies SHA-256, validates the file format, fsyncs it, and atomically installs it in DATA_DIR.

The wrapper then starts the existing standalone OmniRoute runtime and waits for /api/health/ping to prove the database responds before marking the migration completed. A failed download or unhealthy startup records a safe failure code. Failed migrations can be claimed again; expired restore leases can be reclaimed. Neon snapshots remain the fallback for boots without an existing local SQLite or JSON database. A staged JSON file or an explicitly selected remote migration takes precedence over snapshot restore; normal snapshot creation continues after the imported database is ready.

## Data model

The first release uses one metadata table:

omniroute_migrations(id, installation_id, object_key, filename, format, content_type, byte_length, sha256, state, created_at, expires_at, uploaded_at, claimed_at, claim_lease_until, completed_at, failure_code)

The installation_id is currently the fixed value primary. The table has a unique object key, a format constraint, a digest constraint, and indexes for state/installation and expiry. Future account ownership tables are intentionally deferred.

## Security and operational requirements

- Keep the `omniroute-migrations` bucket private.
- Keep Neon S3 credentials and database credentials inside the Neon Function runtime only.
- Use random object keys and exact-object, short-lived presigned URLs.
- Use HTTPS and an exact portal-origin CORS allowlist; never wildcard credentialed CORS.
- Do not store the migration secret in browser storage, query strings, client bundles, or logs.
- Enforce file size before issuing a URL and again while Render streams the object.
- Verify actual bytes at Render, not just the browser's declared checksum.
- Make finalize idempotent and restore claims lease-protected.
- Never overwrite an existing local database.
- Keep the original object available after failed restore.
- Run the scheduled expiry cleanup and confirm object retention behavior on a disposable branch.
- Verify the bucket's browser CORS behavior on a disposable branch before enabling GitHub Pages.

## Delivery sequence

1. Implemented: migration API, Postgres metadata schema, single-owner secret guard, and presigned URLs.
2. Implemented: GitHub Pages portal with incremental SHA-256 and direct object upload.
3. Implemented: Render startup bootstrap with SQLite/JSON format dispatch, checksum validation, and no-overwrite behavior.
4. Implemented: unit coverage for format/secret contracts, browser hashing, Neon config parsing, atomic installation, and recovery markers. End-to-end concurrency, malformed-file, and storage cleanup tests remain part of the disposable-branch gate.
5. Remaining: disposable Neon branch + Render end-to-end test, including memory measurements and restore recovery.
6. Production configuration only after the preceding gates pass.
7. Neon Auth and Supabase Auth adapters remain deferred to a separate milestone.

## Non-goals

- Do not store SQLite bytes in PostgreSQL BYTEA.
- Do not let GitHub Pages connect directly to Neon SQL or hold S3 credentials.
- Do not let users provide arbitrary Neon/Supabase connection strings.
- Do not enable automatic restore without an explicit migration ID.
- Do not remove existing SQLite/JSON import or Neon snapshot recovery paths.

**Durable snapshot size limit:** Remote SQLite migrations are capped at 64 MiB, matching the Render Neon snapshot ceiling. Imports above this limit must be rejected before upload; increasing it requires a corresponding durable-storage and memory-budget change.
