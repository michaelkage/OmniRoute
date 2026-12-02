# Deploy OmniRoute to Render

This guide deploys the maintained Render profile directly from GitHub. No AI assistant,
local checkout, shell session, or hand-written environment configuration is required.

## What you need

- A GitHub account.
- A Render account.
- A Neon account and a PostgreSQL database. Render's free web-service filesystem is
  ephemeral, so the Neon snapshot integration is required if you want data to survive
  restarts and instance replacement.
- The Neon PostgreSQL connection string. Use a connection string with TLS enabled
  (Neon connection strings normally include `sslmode=require`).

## Deploy

1. Create a Neon project and database. Copy its PostgreSQL connection string and keep it
   private.
2. Open the **Deploy to Render** link in the repository README.
3. Sign in to Render and authorize access to the repository fork if prompted.
4. Review the Blueprint plan and apply it. Render generates `JWT_SECRET`,
   `API_KEY_SECRET`, and `INITIAL_PASSWORD` automatically.
5. Before the first successful boot, open the new service in Render, go to **Environment**,
   and add `DATABASE_URL` with the Neon connection string. Do not put it in source control,
   a Docker build argument, or a `NEXT_PUBLIC_*` variable. Save the change to trigger a deploy.
6. Wait for the deployment to become Live, then open the service URL.
7. In the Render service's Environment page, reveal/copy the generated
   `INITIAL_PASSWORD` and use it for the first dashboard login. Change it immediately
   in the dashboard. The password is persisted in the application database, so changing
   the environment variable later does not reset an already initialized password.

## What the Blueprint configures

- Docker build from the repository's production Dockerfile.
- `/api/health` health checks.
- Production host binding and the writable SQLite data directory.
- A 192 MiB Node.js heap target and four concurrent upstream connections to leave
  cgroup headroom for native SQLite, Next.js runtime allocations and child processes.
- Eager model-catalog cache warmup disabled on the Free profile. Background schedulers,
  credential refresh, memory backends and backup scheduling remain enabled.
- Neon snapshot persistence, a 10-minute snapshot interval, and three retained snapshots.
- A 64 MiB SQLite snapshot ceiling and a 64 MiB helper V8 heap target.
- Generated JWT, API-key and initial dashboard-password secrets.
- A manual `DATABASE_URL` prompt so each deployment uses its own Neon database.

The Neon snapshot helper streams SQLite dumps, compression, Base64 transfer, restore
decoding and SQLite reconstruction. It avoids loading the complete database or SQL dump
into Node.js memory. Cold restore also caps expanded SQL staging at 256 MiB on disk, then
streams that file into SQLite.

The 192 MiB heap target is not a hard container-memory limit. Native modules, Next.js,
buffers and helper processes use memory outside the V8 heap. Keep concurrency conservative
and inspect Render memory metrics during real imports and snapshots. Do not increase the
heap or snapshot ceiling merely to silence a failed operation.

## Verify the deployment

- Render reports the service as **Live**.
- `https://YOUR-SERVICE.onrender.com/api/health` returns a healthy response.
- The service logs contain `[NEON] SQLite recovery snapshots enabled` and, after the
  first successful snapshot, `[NEON] snapshot saved`.
- Complete the dashboard's first-login password change.
- Add at least one provider and verify a test request before importing production data.
- Observe memory during normal traffic, snapshot creation and cold restore. A successful
  liveness probe alone does not prove database readiness or persistence.

A configured `DATABASE_URL` is not proof that snapshots are working. Check for the
successful snapshot log entry.

## Database migration formats

OmniRoute supports importing both native SQLite database files (`.db`, `.sqlite`, and
`.sqlite3`) and OmniRoute JSON database exports. Use the format-aware importer in the
dashboard for manual imports. A JSON export is not a SQLite file and must never be passed
to `sqlite3` or renamed to a SQLite extension.

The remote migration implementation is committed behind an explicit opt-in; it is not
enabled on the production Render service. The GitHub Pages portal uploads SQLite or JSON
exports directly to the dedicated private Neon `omniroute-migrations` bucket through one-hour presigned URLs. The
Neon Function keeps migration metadata in Postgres, enforces the single-installation secret,
and issues renewable restore leases. Render streams and verifies the selected object before
atomically staging SQLite as storage.sqlite or JSON as db.json. The existing JSON-to-SQLite
startup migration performs the full JSON import and schema validation. An hourly Neon
Function trigger removes abandoned uploads after 24 hours. Completed source objects remain available indefinitely and can only be removed through an authenticated operator purge after an independent backup has been verified.

JSON uploads are capped at 8 MiB on the Free profile because the legacy JSON-to-SQLite importer parses the full document in memory; use SQLite for exports between 8 and 128 MiB. SQLite uploads are capped at 128 MiB on the Render Free profile to bound restore time and disk use; larger files are outside this first release.

The first release is single-owner and single-installation. It uses one high-entropy
OMNIROUTE_MIGRATION_SECRET configured only on the Neon Function and Render, and entered
manually into the portal for the current browser session. Neon Auth, Supabase Auth, OAuth,
account linking, and multi-user ownership are paused for a later milestone.

The Docker startup wrapper only attempts remote restore when
OMNIROUTE_REMOTE_MIGRATION_ID is explicitly configured. A local database is never
overwritten. A durable, checksum-bound marker lets the wrapper resume a previously
interrupted remote restore and only complete it after the database health check passes. Do not configure production until
the Neon Object Storage CORS policy, disposable-branch end-to-end restore, recovery behavior,
and Render memory use have all been verified. The static portal contains no Neon credentials
or reusable migration secret.

See [Remote database migration architecture](../architecture/REMOTE_DATABASE_MIGRATION.md)
for the protocol, identity model, security requirements, restore behavior, and rollout gates.

## Updating

The Blueprint disables automatic deploys intentionally. This prevents a maintainer's
push from unexpectedly redeploying every independent instance created from the public
Deploy button. To update later, open the service in Render and use **Manual Deploy → Deploy
latest commit** when you are ready. Keep `render.yaml` and this guide together when changing
deployment requirements. Review the Render Blueprint plan before applying infrastructure
changes.

## Troubleshooting

| Symptom | Action |
| --- | --- |
| Blueprint asks for `DATABASE_URL` | Paste the Neon PostgreSQL connection string, including TLS settings |
| Container exits because `DATABASE_URL` is missing | Confirm the value was saved in Render Environment and redeploy |
| Login says too many failed attempts | Wait for the rate limit to clear; use the dashboard password already stored in the database |
| Neon snapshot fails | Check the Neon URL, database permissions, and `psql`/SQLite helper logs |
| Snapshot refuses the database size | The current safety ceiling is 64 MiB; do not raise it without validating cold-start restore memory |
| Service loses data after restart | Confirm Neon snapshots are succeeding; the Render Free filesystem is not durable |
| Service reaches its memory limit | Keep the 192 MiB heap target and four-connection cap; inspect memory during snapshots before changing either |
| Model catalog first request is slower after boot | The Free profile skips eager catalog warmup; the cache is populated by normal requests |

## Other hosting

For Docker, VPS, or a platform with persistent disks, follow the normal Docker deployment
and set a persistent `DATA_DIR`. Neon snapshot persistence is optional when the host
provides reliable durable storage and backups.
