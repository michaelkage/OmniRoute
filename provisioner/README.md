# OmniRoute Deployment Control Plane

This service is the authenticated control plane behind the GitHub Pages setup portal. It is separate from customer OmniRoute databases and from the single-owner migration Function.

## Deploy

Deploy `provisioner/` as a Node 24 web service on Render:

- Root directory: `provisioner`
- Build command: `npm install --omit=dev`
- Start command: `npm start`
- Health check: `/healthz`

Use a dedicated Neon Postgres project/database for the control plane. Do not use the migration test branch or a customer's application database.

## Required environment

| Variable | Purpose |
|---|---|
| `DATABASE_URL` | Dedicated control-plane Postgres connection |
| `GITHUB_CLIENT_ID` | GitHub OAuth App client ID |
| `GITHUB_CLIENT_SECRET` | GitHub OAuth App secret |
| `PUBLIC_BASE_URL` | HTTPS base URL of this API |
| `ALLOWED_ORIGIN` | Exact HTTPS origin of the setup portal |
| `APP_RETURN_PATH` | Same-origin return path, defaults to `/setup/` |
| `CREDENTIAL_ENCRYPTION_KEY` | 32-byte hex AES-256-GCM key |
| `NODE_ENV` | Set to `production` |
| `COOKIE_SAMESITE` | Defaults to `None` for separate Pages/API origins |

Generate the encryption key with `openssl rand -hex 32`. Store it only in the hosting provider's secret manager. Never commit it or put it in the static site.

Register the GitHub OAuth callback as `PUBLIC_BASE_URL/auth/github/callback`. The OAuth App requests only `read:user user:email`; Render and Neon are connected separately using provider API keys.

## Supported API

- `GET /auth/github` and `GET /auth/github/callback`: GitHub login.
- `GET /api/me`: current account.
- `GET|POST /api/connections`: list or securely connect Render/Neon.
- `GET /api/connections/render/resources` and `/api/connections/neon/resources`: discover workspaces/projects.
- `POST /api/deployments/plan`: create a ten-minute, one-use deployment plan.
- `POST /api/deployments`: consume a reviewed plan using an idempotency key and provision Render + Neon.
- `GET /api/deployments/:id`: read deployment state.
- `POST /api/logout`: revoke the current session.

Provider credentials are envelope-encrypted with AES-256-GCM. Database rows contain ciphertext, IV, tag and algorithm metadata. API responses never return stored credentials.

## Initial provider capability

The first executable preset creates or selects a Neon project, retrieves its pooled Postgres URI, creates a Render Docker web service for the OmniRoute repository, and injects the database URL and generated application secrets. It deliberately disables auto-deploy on the newly created service until the first deployment is verified.

This first release does not yet provision Neon Object Storage, migration Functions, custom domains, Supabase, Hostinger, or local agents. Those are separate adapters and templates, not hidden manual steps.
