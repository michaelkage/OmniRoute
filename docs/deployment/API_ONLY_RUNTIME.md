# API-only OmniRoute runtime

OmniRoute can run as a routing backend without shipping or serving its dashboard UI. For an Axiom-managed deployment, use the API-only build profile and headless runtime together.

This deliberately keeps the existing Next.js HTTP API and routing implementation. It does **not** replace OmniRoute's provider adapters, OpenAI-compatible endpoints, Anthropic-compatible endpoints, management API, authentication, or health checks. Axiom owns the product UI and autonomous-work lifecycle.

## Recommended deployment settings

For a new Render web service (or a separately staged service), configure:

| Setting | Value |
| --- | --- |
| Build command | `npm ci --include=optional --no-audit --no-fund --legacy-peer-deps && npm run build:api-only` |
| Start command | `npm run start:headless` |
| Health check path | `/api/monitoring/health` |
| Runtime | Node.js version supported by `package.json` |

The scripts are explicit aliases:

- `npm run build:api-only` sets `OMNIROUTE_BUILD_BACKEND_ONLY=1`. The isolated build temporarily replaces App Router UI entrypoints with tiny server stubs, keeps HTTP `route.ts` handlers and metadata routes, builds the standalone server, and restores the original tracked source files in a `finally` block.
- `npm run start:headless` sets `OMNIROUTE_HEADLESS=1`. Dashboard and home paths return a JSON 404, and optional dashboard-only boot subsystems are skipped. Proxy-core services remain enabled.

Do not set the build-only flag solely at runtime: it must be present while `next build` runs. Do not omit the headless start flag: that ensures dashboard requests receive an explicit disabled response instead of an empty stub page.

## Docker

Build a dashboard-free image with:

```bash
docker build --build-arg OMNIROUTE_BUILD_BACKEND_ONLY=1 -t omniroute-api .
```

Set `OMNIROUTE_HEADLESS=1` on the container at runtime. The Docker build argument defaults to `0`, so existing full-dashboard image builds remain unchanged.

## API surface retained

- `/v1/*` and OpenAI-compatible aliases, including chat completions, responses and models.
- `/v1beta/*` and supported provider-compatible routes.
- `/api/*` management and integration endpoints, subject to their existing authorization tiers.
- `/api/monitoring/health`.
- Existing API-key enforcement, provider credentials, routing, fallbacks, streaming and usage accounting.

Dashboard routes (`/dashboard/*` and `/home/*`) are disabled in headless mode. The management API remains available to the OmniRoute CLI and authorized clients; headless mode is not an authorization boundary. Keep `REQUIRE_API_KEY`, management API credentials, TLS, and network access controls configured as appropriate. Never put provider secrets or OmniRoute management credentials in Axiom's browser client.

## Verification before switching traffic

Run the focused helper tests and then a full API-only build:

```bash
node --test tests/unit/build/backend-only-profile.test.mjs
npm run build:api-only
npm run start:headless
```

Against a running instance, verify:

```bash
curl -i http://localhost:20128/api/monitoring/health
curl -i http://localhost:20128/v1/models
curl -i http://localhost:20128/dashboard
```

The health endpoint and models endpoint should respond according to their configured authentication policy; `/dashboard` should return HTTP 404 with `{"error":"dashboard disabled (headless)"}`.

A successful build is not a production cutover. Validate provider credentials, streaming, model routing, health checks, memory use and restart behavior in a separate service before changing any existing production endpoint. The API-only build is opt-in and does not alter the default developer build.
