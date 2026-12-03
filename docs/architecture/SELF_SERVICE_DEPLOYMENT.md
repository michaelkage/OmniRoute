---
title: "Self-Service Deployment Provisioner"
version: 1
status: design
lastUpdated: 2026-12-02
---

# Self-service deployment provisioner

## Product contract

A new OmniRoute installation must be deployable without ChatGPT, an AI coding agent, a terminal session with an expert, or manual editing of provider-specific configuration.

The user flow is:

1. Open the OmniRoute GitHub Pages setup site.
2. Sign in with GitHub.
3. Select a versioned deployment preset.
4. Connect the hosting provider and database provider using the provider's own authorization flow or a scoped API token.
5. Review the exact resource and permission plan, then confirm deployment.
6. Watch deterministic provisioning and health checks complete.
7. Receive the application URL, initial owner setup link, backup status, and recovery instructions.

The setup site is a control-plane client, not a privileged deployment engine. No provider credential is stored in browser storage or sent to GitHub Pages as a build-time variable. The browser receives only short-lived session credentials and redacted deployment state.

No LLM, AI API, prompt, or AI-generated configuration is required at runtime. Templates and provider adapters are deterministic, versioned software.

## Architecture decision

Use a separately operated, multi-tenant deployment control plane. Do not turn the current single-owner `omnimigrate` Function into a public multi-tenant control plane.

The current migration Function remains a narrowly scoped transport/restore service for one OmniRoute installation. Its `primary` installation identity and shared bearer secret are not suitable for public customer accounts.

Components:

- **GitHub Pages setup UI:** static application, sign-in handoff, template selection, provider connection screens, plan review, progress and recovery UI.
- **Control-plane API:** authenticated backend with durable deployment orchestration. It owns identity, provider connections, template versions, deployment state, audit events and short-lived execution leases.
- **Control-plane database:** separate from customer application databases. It must remain available when a customer chooses Neon, Supabase, Render Postgres, Hostinger, or a local SQLite installation.
- **Credential vault:** envelope-encrypted provider tokens and secrets. Encryption keys live outside the database in a managed secret/KMS facility. Decryption is available only to the adapter that needs a credential.
- **Provider adapters:** GitHub, Render, Neon, Supabase, Hostinger/VPS, generic SSH/Docker and local agent adapters.
- **Template registry:** signed, immutable template versions with schema validation and explicit resource/permission declarations.
- **Local runner:** optional outbound-only agent for local machines and hosts that cannot be safely configured through a cloud provider API.

The control plane may itself be hosted on Neon, but its identity and state database must not be the same tenant-selected Neon/Supabase database being provisioned.

## Identity and provider connections

### Sign-in

Use GitHub OAuth or a GitHub App installation flow for the initial identity provider. The OAuth callback and token exchange happen on the control-plane API, never in the static page. Sessions use secure, HttpOnly, SameSite cookies; the static site uses a same-origin API gateway or a narrowly configured credentialed CORS policy.

A user account is distinct from a provider connection. Signing in with GitHub does not grant access to Render, Neon, Supabase, Hostinger, or a local machine.

A one-time operator setup is required to register OmniRoute's GitHub OAuth App/GitHub App and configure its callback URL and secrets. After that, ordinary users do not need an AI or a manual repository configuration session.

### Provider authorization

Prefer provider OAuth where a provider offers a supported authorization flow. Otherwise accept a scoped API token once, transmit it only over TLS to the control plane, validate it immediately, and store it encrypted. Never ask users to paste database passwords into GitHub Pages or a URL.

Required adapters:

| Provider | Connection method | Provisioning responsibility |
|---|---|---|
| GitHub | GitHub App installation / OAuth | Repository access, template checkout, deployment metadata |
| Render | Provider OAuth if available; otherwise scoped API key | Create/update web service, environment variables, deploy, logs and health checks |
| Neon | Scoped API key | Project/branch, Postgres, private Object Storage, Function, triggers, schema and connection strings |
| Supabase | Scoped access token | Project/database, migrations, Storage, Edge Functions, secrets and health checks |
| Hostinger | Hostinger API where supported; otherwise SSH key | VPS discovery/provisioning, firewall, Docker, TLS and service deployment |
| Generic VPS/hosting | SSH key or supported provider API | Docker/Compose or supported runtime deployment |
| Local machine | One-time enrollment code and local agent | Local Docker/Compose or native process deployment |

Provider APIs differ in what they can create. The UI must show a provider capability matrix and must not claim that an unsupported resource can be provisioned automatically. For example, a generic shared-hosting account without Docker, SSH, or an application runtime is not equivalent to a VPS.

## Local deployments

A browser cannot safely configure localhost, a private LAN host, or a machine behind NAT by making arbitrary requests from GitHub Pages.

Local support therefore uses an explicit local runner:

1. The setup UI creates a short-lived, single-use enrollment code.
2. The user runs the signed OmniRoute runner once on the target machine or installs it through the supported package manager.
3. The runner establishes an outbound TLS connection to the control plane and exchanges the enrollment code for a device identity.
4. The control plane sends only signed, allow-listed template operations.
5. The runner reports step output and health checks without exposing its local filesystem or shell as a general-purpose remote execution API.

The runner must support revocation, lease expiry, command allow-lists, pinned template digests, bounded logs, and explicit approval for destructive operations. No inbound firewall port or public tunnel is required.

## Template and adapter contracts

A template is immutable and versioned. It declares:

- supported hosting/database combinations;
- required and optional provider capabilities;
- resource names, regions and plan constraints;
- environment variable mappings and secret destinations;
- database migrations and storage/function configuration;
- health checks and recovery actions;
- required permissions and expected cost class;
- rollback policy and resources that must never be deleted automatically.

Every adapter implements the same deterministic contract:

```ts
interface ProviderAdapter {
  validateCredentials(input): Promise<CredentialValidation>;
  discover(input): Promise<DiscoveredResources>;
  plan(template, input): Promise<ProvisionPlan>;
  apply(plan, context): Promise<AppliedResources>;
  verify(resources, context): Promise<VerificationResult>;
  rollback(resources, context): Promise<RollbackResult>;
  disconnect(connectionId): Promise<void>;
}
```

Adapter methods must be idempotent. Resource creation uses provider-side idempotency keys where available and stable OmniRoute ownership tags otherwise. Retries resume from durable step state rather than replaying all provisioning blindly.

## Deployment state machine

```text
draft
  -> validating
  -> planned
  -> awaiting_confirmation
  -> provisioning
  -> deploying
  -> verifying
  -> completed

Any non-terminal state -> failed
failed -> retryable (only after a fresh plan and lease)
provisioning/deploying -> rolling_back (only for resources declared safe to roll back)
rolling_back -> rolled_back | rollback_failed
```

Each step stores an idempotency key, attempt count, start/end timestamps, redacted result, provider resource IDs, retry policy and lease. Workers claim steps transactionally. Expired leases are recoverable. User-visible progress is derived from durable state, not process memory.

The plan is shown before applying. It identifies resources to create, resources to modify, permissions requested, estimated costs when the provider supplies them, and any destructive action. Production data is never deleted or replaced by a template apply.

## Data model

The control-plane database owns at least:

- `users`
- `sessions`
- `provider_connections`
- `provider_credentials` (ciphertext and key version only)
- `deployment_templates`
- `template_versions`
- `deployments`
- `deployment_steps`
- `deployment_resources`
- `device_enrollments`
- `local_agents`
- `audit_events`

Every tenant-owned row includes `user_id` or an explicit organization/installation owner. Enforce tenant isolation in SQL and API authorization, not only in the UI. Provider credentials are never returned by list/detail endpoints after creation.

## Security requirements

- Encrypt provider credentials with envelope encryption and rotate encryption keys.
- Use provider-scoped permissions and explain each requested scope.
- Keep tokens out of browser local/session storage, URLs, logs, workflow artifacts and client bundles.
- Use HttpOnly secure sessions, CSRF protection, strict Origin checks and rate limits.
- Validate all provider resource IDs against the authenticated connection owner.
- Prevent SSRF: provider API hosts are fixed allow-lists; user-supplied URLs cannot be fetched by the control plane.
- Never accept arbitrary shell commands from a template or browser request.
- Pin templates by immutable digest and verify signatures before execution.
- Redact tokens, database URLs, passwords and private keys from all logs and progress events.
- Require explicit confirmation for deletion, database replacement, firewall exposure, domain changes and paid plan upgrades.
- Disconnecting a provider revokes stored credentials and invalidates active execution leases.
- Audit login, connection, plan, apply, rollback, export, purge and disconnect operations.

## Initial preset catalogue

1. **Render + Neon (recommended):** deploy the OmniRoute Docker service, provision or select a Neon Postgres project/branch, configure private snapshot/migration storage, apply schema and environment, deploy, and verify health.
2. **Render + Supabase:** deploy the same application with Supabase-backed persistence and required storage/functions configured through the Supabase adapter.
3. **Hostinger VPS + Neon:** provision or select a VPS, configure Docker, firewall and TLS, deploy OmniRoute, and connect the selected Neon backend.
4. **Hostinger VPS + Supabase:** VPS deployment plus Supabase database/storage configuration.
5. **Docker on local machine:** enroll the local runner, install the pinned OmniRoute image, configure persistent volumes and health checks, and optionally connect Neon or Supabase.
6. **Bring-your-own host:** generic SSH/Docker adapter for supported VPS providers. Shared hosting is supported only where its runtime capabilities satisfy the template contract.

The preset catalogue is data, not hard-coded provider-specific UI. Adding a new provider should require a validated adapter and template capability declaration, not a rewrite of the wizard.

## Delivery phases

### Phase A: safe foundations

- Keep PR #10's single-owner database transfer path isolated.
- Establish the control-plane database, session model, encrypted credential vault and audit schema.
- Register the GitHub OAuth App/GitHub App once.
- Implement template schema validation and durable workflow state.

### Phase B: first end-to-end preset

- GitHub identity and repository selection.
- Render adapter: validate connection, create/update service, set secrets, trigger deploy and verify health.
- Neon adapter: validate connection, create/select project and branch, provision Postgres/storage/Function, apply schema and return a connection reference.
- Render + Neon preset with preview plan, confirmation, retry and rollback.
- Automated disposable-account integration tests.

### Phase C: additional providers

- Supabase adapter and Render + Supabase preset.
- Hostinger API/VPS adapter.
- Generic SSH/Docker adapter.
- Local runner and local Docker preset.

### Phase D: self-service production readiness

- Organization/team ownership, role-based access, quotas and billing.
- Credential rotation, disconnect/revoke, disaster recovery and security review.
- Provider API contract tests, fault injection, tenant-isolation tests and documented support matrix.

## Acceptance criteria

A first-time user with a GitHub account and valid Render and Neon authorizations can:

1. sign in without AI assistance;
2. select Render + Neon;
3. select an existing or new Neon project and Render workspace;
4. review a complete resource/permission plan;
5. confirm once;
6. watch the workflow provision resources, deploy OmniRoute and pass health checks;
7. access the resulting URL and recovery controls;
8. disconnect either provider without leaking or retaining its credentials.

The same workflow must be reproducible from the UI and from a versioned CLI command. A provider outage or interrupted browser session must not leave the deployment state ambiguous.
