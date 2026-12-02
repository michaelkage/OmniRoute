# Remote database migration architecture

Status: proposed implementation contract for the remote migration feature.

## Goals

- Let an operator stage an existing OmniRoute database before a Render instance boots.
- Keep the database bytes out of the browser's JavaScript memory after selection and out of the Render upload request path.
- Preserve both supported import formats: native SQLite database files (`.db`, `.sqlite`, `.sqlite3`) and OmniRoute JSON database exports.
- Bind every upload, stored object, restore claim, and download to an authenticated owner and a specific OmniRoute installation.
- Keep the current local SQLite runtime and Neon snapshot/restore mechanism. Remote object storage is the bootstrap transport, not a database-engine migration.

## Architecture decision

Use a static GitHub Pages portal for the UI, an authenticated server-side migration API for authorization and orchestration, and the existing private Neon Object Storage bucket for encrypted-at-rest object storage. Use short-lived presigned S3 PUT/GET URLs so the portal and Render transfer bytes directly to/from Neon Object Storage. The browser must never receive Neon S3 credentials, database credentials, provider refresh tokens, or a reusable installation secret.

The migration API may be hosted as a Neon Function or as a separately deployed trusted service. It must be the only component allowed to mint upload/download URLs, create migration records, and issue restore claims. Do not implement authorization in the GitHub Pages client.

## Formats and validation

The portal must offer an explicit format selector and validate the extension, declared MIME type, and actual content:

- SQLite: `.db`, `.sqlite`, `.sqlite3`. Validate the SQLite header, run a read-only integrity check in an isolated worker/service, and reject malformed or encrypted databases unless support is explicitly added.
- OmniRoute JSON export: `.json`. Validate the export schema/version and size limits using the same import compatibility rules as OmniRoute's existing JSON import. Do not treat arbitrary JSON as a database.

Store the original upload unchanged. Record format, byte length, SHA-256, detected export/schema version, uploader identity, installation identity, and timestamps. A restore worker downloads to a private temporary file, verifies byte length and SHA-256, then routes the file through the existing SQLite or JSON import implementation. JSON must not be renamed to SQLite or passed to sqlite3. Preserve the existing importer's validation, backup, and atomic-replacement guarantees.

## Ownership and authorization model

Do not use a bucket name, object key, URL secrecy, Render service ID, or user-supplied installation label as proof of ownership.

Use two layers:

1. **OmniRoute installation identity.** On first provisioning, generate a cryptographically random installation ID and a high-entropy installation credential (at least 256 bits). Store only a one-way hash of the credential in the migration service. The credential is a bootstrap/recovery factor, not a human identity. Render receives it as a server-only secret. It is never prefixed with `NEXT_PUBLIC_`, logged, returned by an API, or stored in the static portal.
2. **Verified account identity.** Design the schema now for an identity tuple `(provider, provider_issuer, provider_subject)`, where provider can later be Neon Auth, Supabase Auth, or another supported OIDC provider. Validate issuer, audience, signature, expiry, nonce/state, and subject server-side. Do not trust email addresses as stable identifiers and do not link accounts solely because email strings match. A provider subject is unique only within its issuer.

Every migration record is owned by one verified account and is explicitly bound to one installation. Authorization checks must verify both the authenticated owner and the installation binding before presigning an upload, reading metadata, claiming a restore, or downloading an object. Cross-owner and cross-installation requests return the same not-found response to avoid object enumeration.

For the initial rollout before external identity providers are integrated, require proof of possession of the installation credential through a short-lived, single-use pairing flow. Pairing creates a browser session bound to the installation and an explicit owner record. Do not place the raw credential in a query string or localStorage. Use an HttpOnly, Secure, SameSite cookie for the portal session and CSRF protection for state-changing requests. Make provider identity linking an additive operation that requires an already authenticated session plus fresh proof of the new provider identity.

## Upload protocol

1. The portal authenticates and selects a target installation.
2. The API checks owner and installation authorization, validates the requested format and size, allocates a random migration ID and non-guessable object key, and returns a short-lived presigned PUT URL plus required headers.
3. The browser uploads directly to the private bucket. Use multipart upload for files above the single-PUT threshold; cap total bytes and part count server-side.
4. The portal calls finalize. The API verifies the object exists, checks actual size and metadata, then marks the migration as uploaded/validating.
5. A trusted worker streams the object to a private temporary file, calculates SHA-256 while downloading, performs format-specific validation, and marks it ready only when all checks pass.
6. The portal displays status from an owner-authorized status endpoint.

Never trust browser-supplied checksum, content type, byte count, or a successful PUT response as validation.

## Render bootstrap and restore

Render starts with the current local-database bootstrap behavior. If a valid local database exists, do not overwrite it. Otherwise, it presents its installation identity to the migration API and requests the oldest/newest explicitly selected ready migration for that same installation. The API atomically claims one migration using a lease and returns a short-lived presigned GET URL.

Render streams the object to a mode-0600 temporary file with a strict byte limit, verifies SHA-256, and dispatches to the existing SQLite or JSON import path. The import path must retain its backup and atomic-replacement behavior. Mark the migration completed only after the imported database passes readiness/integrity checks. A crashed restore can be retried after the lease expires. A failed restore must leave the original object available and must not replace a valid live database.

Remote bootstrap is opt-in initially. Existing Neon snapshot restore remains the fallback and must not be removed until the remote path has end-to-end tests and an explicit precedence policy. Never silently choose a remote upload over a newer local database or an existing Neon snapshot.

## Data model

Minimum logical records:

- `installations(id, credential_hash, created_at, revoked_at)`
- `identities(id, provider, issuer, subject, created_at, unique(provider, issuer, subject))`
- `installation_owners(installation_id, identity_id, role, created_at)`
- `migrations(id, installation_id, owner_identity_id, object_key, format, state, byte_length, sha256, schema_version, created_at, expires_at, claimed_at, claim_lease_until, completed_at, failure_code)`
- `migration_audit(id, migration_id, actor_identity_id, action, created_at, safe_metadata)`

Use foreign keys, unique constraints, state-transition guards, short retention for abandoned uploads, and immutable ownership fields. Never put raw secrets or provider tokens in audit metadata.

## Security requirements

- Private bucket only; deny anonymous reads and writes.
- Presigned URLs scoped to one exact object and one method, with short expiry and signed content headers.
- Random object keys unrelated to account email or installation labels.
- API rate limits for pairing, URL issuance, finalize, and restore claims.
- CSRF protection for cookie-authenticated writes; strict CORS allowlist for the portal origin.
- No wildcard CORS with credentials.
- No secrets in query strings, logs, client bundles, analytics, or error responses.
- Verify ownership on every read and write, not only at upload creation.
- Enforce maximum file size both before issuing an upload URL and while receiving/validating it.
- Make finalize and restore claims idempotent; use DB transactions/leases to prevent concurrent claims.
- Expire unclaimed migrations and delete their objects; retain completed migration objects according to an explicit recovery policy.
- Audit owner changes, identity linking, upload, download, restore, deletion, and revocation.

## Delivery sequence

1. Reuse the existing private Neon `uploads` bucket only after confirming it is on the intended production branch and defining a dedicated prefix and lifecycle policy.
2. Implement migration API, schema, pairing, owner/installation authorization, and URL signing.
3. Implement format-aware validation and streaming object transfer for SQLite and JSON.
4. Implement the static GitHub Pages portal with pairing, upload progress, status, and explicit target installation selection.
5. Implement Render bootstrap download and import dispatch behind an opt-in flag.
6. Add provider identity adapters (Neon Auth first, Supabase Auth second) without changing the ownership contract.
7. Run isolated end-to-end tests for cross-owner denial, cross-installation denial, expired URLs, checksum mismatch, malformed SQLite, invalid JSON exports, interrupted uploads, duplicate finalize, concurrent restore claims, and crash/retry.
8. Enable the feature for production only after restore precedence, rollback, memory use, and object retention are verified.

## Non-goals

- Do not upload SQLite bytes into a PostgreSQL `BYTEA` column.
- Do not let GitHub Pages connect directly to Neon SQL or hold S3 credentials.
- Do not let users type arbitrary Neon/Supabase connection strings into a shared public endpoint.
- Do not assume that signing in to a provider grants permission to another user's database. Provider OAuth identity and resource authorization are separate checks.
- Do not remove the current SQLite importer, JSON importer, or Neon snapshot recovery path.
