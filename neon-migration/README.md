# OmniRoute remote migration API

This is a dedicated Neon Function control plane. It stores migration metadata in Postgres and file bytes in the dedicated private `omniroute-migrations` bucket; the existing `uploads` bucket is left untouched. It does not modify OmniRoute's live SQLite database.

## Security model

The first release is intentionally single-owner. Generate one random secret with at least 32 random bytes using `openssl rand -hex 32` and configure the same value as `OMNIROUTE_MIGRATION_SECRET` in the Neon Function and Render. The browser portal asks for this key at runtime; it is never embedded in GitHub Pages, local storage, or a URL.

The API exposes only one logical installation (`primary`). Do not reuse this key for another OmniRoute installation. Provider sign-in and multi-account ownership are explicitly out of scope for this release.

## Deploy

1. Create a dedicated Neon branch for migration testing before using production.
2. Confirm Object Storage is enabled; `neon deploy` creates the dedicated private `omniroute-migrations` bucket on that branch without modifying the existing `uploads` bucket.
3. From this directory, install dependencies and use Neon CLI 4.21 or newer (required for `neon.ts` Function Triggers):
   ```sh
   npm install
   neon link
   neon env pull
   ```
   During `neon link`, select the disposable test branch explicitly. Confirm the linked branch in `.neon` before running `neon config plan` or `neon deploy`; do not link the production branch for the first test.
4. Add `OMNIROUTE_MIGRATION_SECRET` to the ignored local env file. Set `OMNIROUTE_MIGRATION_PORTAL_ORIGIN` to the exact GitHub Pages origin, without a path.
5. Review `neon config plan`, then deploy the declared function, bucket, and scheduled cleanup trigger with `neon deploy --env .env.local` (or the env file actually used by your Neon CLI). If Neon returns `404 function triggers not available for this project`, deploy the Function separately with `neon functions deploy omnimigrate --src src/index.mjs`; the authenticated `/v1/admin/cleanup` endpoint remains available for manual cleanup until Function Triggers are enabled.
6. Apply the exact-origin CORS rule to the disposable branch bucket with `npm run configure-cors` after `neon env pull`; the script reads `.env.local`, writes only the required PUT/GET methods and signed upload headers for the configured Pages origin, then reads the policy back and fails closed if it does not match. CORS provisioning is deliberately separate from Function startup: a bucket-policy error must never make the authenticated migration API unavailable.
7. Retrieve the deployed endpoint with `neon functions get omnimigrate` and use its `invocation_url`.
8. Set the same secret and the Function invocation URL in Render as `OMNIROUTE_MIGRATION_SECRET` and `OMNIROUTE_MIGRATION_API_URL`. Add `OMNIROUTE_REMOTE_MIGRATION_ID` only when you intentionally want that Render service to restore a specific uploaded migration.
9. Never commit the env file or paste the secret into an issue, pull request, or deployment log.

## Protocol

- `POST /v1/migrations`: create metadata and issue a one-hour presigned PUT URL.
- `POST /v1/migrations/:id/finalize`: verify object length and signed metadata, then mark it ready.
- `GET /v1/migrations/:id/status`: inspect state.
- `POST /v1/migrations/:id/claim`: Render claims a ready migration using a 15-minute lease and receives a short-lived GET URL.
- `POST /v1/migrations/:id/complete`: mark successful restore after OmniRoute's database health endpoint responds.
- `POST /v1/migrations/:id/fail`: record a safe failure code.
- `POST /v1/admin/cleanup`: remove expired unfinished uploads (scheduled hourly when Neon Function Triggers are available).
- `POST /v1/admin/migrations/:id/purge`: irreversibly delete a completed source object and metadata. Use only after verifying an independent backup.
- Neon runs an hourly scheduled cleanup. Unfinished uploads expire after 24 hours; completed objects and metadata are retained until an operator explicitly purges them. A completed migration can be restored again for as long as its source object is retained if Render's ephemeral filesystem is lost. Purge it only after verifying an independent backup; Neon snapshots remain an additional recovery path. If scheduled Neon Function Triggers are unavailable, invoke the authenticated cleanup endpoint periodically with `curl -fsS -X POST "$OMNIROUTE_MIGRATION_API_URL/v1/admin/cleanup" -H "Authorization: Bearer $OMNIROUTE_MIGRATION_SECRET"`. The function deletes abandoned objects explicitly because Neon Object Storage lifecycle rules are stored but not enforced.

Purge a completed source object only after verifying another backup: `curl -fsS -X POST "$OMNIROUTE_MIGRATION_API_URL/v1/admin/migrations/<migration-id>/purge" -H "Authorization: Bearer $OMNIROUTE_MIGRATION_SECRET"`.

SQLite uploads are capped at 128 MiB on the Render Free profile to bound restore time and disk use. JSON imports are capped at 8 MiB because the existing legacy JSON-to-SQLite importer parses the complete JSON document in memory, and Render Free has a 512 MiB container limit. Use SQLite for exports between 8 and 128 MiB; files larger than 128 MiB are not supported by the Render Free migration profile. SQLite and legacy OmniRoute JSON exports are separate formats. Render verifies the downloaded byte count and SHA-256 before installing either format. SQLite integrity and required tables are checked with sqlite3. JSON is staged as `db.json`, which the existing startup migration converts into SQLite.

## Important rollout gates

- Neon Object Storage must permit browser CORS from the exact Pages origin for PUT requests and the signed headers. Verify this on a disposable branch before publishing the portal.
- The API metadata checksum is a client declaration; the Render bootstrap independently hashes the actual downloaded bytes. Do not treat finalize alone as cryptographic file validation.
- Remote restore runs only when `OMNIROUTE_REMOTE_MIGRATION_ID` is explicitly configured and no local database exists.
- Do not configure the production Render service until the disposable branch end-to-end test, restore rollback test, and memory test pass.


## Restore lease ownership

A successful `POST /v1/migrations/:id/claim` response includes an opaque `claimToken` UUID. The token belongs to that individual claim, not to the migration or installation.

Every lease mutation must send the token in its JSON body:

```json
{ "claimToken": "the-token-returned-by-claim" }
```

This applies to `renew`, `complete`, and `fail`. The API checks the token, installation ID, restoring state, and unexpired lease in the same SQL update. A stale worker therefore receives `409` and cannot extend, complete, or fail a lease acquired by another worker.

The Render bootstrap stores the token in the private migration marker beside the installed database metadata. A restarted process may resume only the lease represented by its own marker. Tokens are not returned by the status endpoint and must never be written to application logs. Completing or failing a claim clears the token and lease timestamp.
