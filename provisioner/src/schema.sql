CREATE TABLE IF NOT EXISTS cp_users (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  github_id bigint NOT NULL UNIQUE,
  github_login text NOT NULL,
  github_email text,
  avatar_url text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS cp_oauth_states (
  state_hash text PRIMARY KEY,
  expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS cp_sessions (
  token_hash text PRIMARY KEY,
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  csrf_hash text NOT NULL,
  expires_at timestamptz NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cp_sessions_user_idx ON cp_sessions(user_id);
CREATE TABLE IF NOT EXISTS cp_provider_connections (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  provider text NOT NULL CHECK (provider IN ('render','neon','supabase','hostinger')),
  account_label text NOT NULL,
  encrypted_secret jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(user_id, provider)
);
CREATE TABLE IF NOT EXISTS cp_deployments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  idempotency_key text NOT NULL,
  template_id text NOT NULL,
  state text NOT NULL CHECK (state IN ('planned','provisioning','deploying','verifying','completed','failed')),
  input jsonb NOT NULL,
  resources jsonb NOT NULL DEFAULT '{}'::jsonb,
  error_code text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(user_id, idempotency_key)
);
CREATE TABLE IF NOT EXISTS cp_deployment_steps (
  id bigserial PRIMARY KEY,
  deployment_id uuid NOT NULL REFERENCES cp_deployments(id) ON DELETE CASCADE,
  step_key text NOT NULL,
  state text NOT NULL CHECK (state IN ('pending','running','completed','failed')),
  attempts integer NOT NULL DEFAULT 0,
  lease_until timestamptz,
  result jsonb,
  error_code text,
  started_at timestamptz,
  completed_at timestamptz,
  UNIQUE(deployment_id, step_key)
);
CREATE TABLE IF NOT EXISTS cp_audit_events (
  id bigserial PRIMARY KEY,
  user_id uuid REFERENCES cp_users(id) ON DELETE SET NULL,
  action text NOT NULL,
  resource_type text,
  resource_id text,
  metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS cp_deployment_plans (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  token_hash text NOT NULL,
  input jsonb NOT NULL,
  expires_at timestamptz NOT NULL,
  consumed_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cp_deployment_plans_expiry_idx ON cp_deployment_plans(expires_at);

ALTER TABLE cp_deployments ADD COLUMN IF NOT EXISTS initial_password_envelope jsonb;
ALTER TABLE cp_deployments ADD COLUMN IF NOT EXISTS initial_password_revealed_at timestamptz;

ALTER TABLE cp_provider_connections DROP CONSTRAINT IF EXISTS cp_provider_connections_provider_check;
ALTER TABLE cp_provider_connections ADD CONSTRAINT cp_provider_connections_provider_check
  CHECK (provider IN ('render','neon','supabase','hostinger'));

CREATE TABLE IF NOT EXISTS cp_agent_enrollments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  code_hash text NOT NULL UNIQUE,
  expires_at timestamptz NOT NULL,
  consumed_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS cp_local_agents (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id uuid NOT NULL REFERENCES cp_users(id) ON DELETE CASCADE,
  name text NOT NULL,
  platform text NOT NULL,
  token_hash text NOT NULL UNIQUE,
  last_seen_at timestamptz,
  revoked_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cp_local_agents_user_idx ON cp_local_agents(user_id,created_at DESC);
