import http from "node:http";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Pool } from "pg";
import { decryptSecret, encryptSecret, randomToken, safeEqual, sha256 } from "./security.mjs";
import { createNeonProject, createRenderService, getNeonConnectionUri, getRenderDeploy, getRenderService, listProviderResources, validateProviderToken } from "./providers.mjs";

const PORT = Number(process.env.PORT || 10000);
const ORIGIN = process.env.ALLOWED_ORIGIN;
const BASE_URL = process.env.PUBLIC_BASE_URL;
const COOKIE_SECURE = process.env.NODE_ENV === "production";
const COOKIE_SAMESITE = process.env.COOKIE_SAMESITE || "None";
const APP_RETURN_PATH = process.env.APP_RETURN_PATH || "/setup/";
const SESSION_TTL_HOURS = 24 * 7;
const MAX_BODY_BYTES = 64 * 1024;
const pool = new Pool({ connectionString: process.env.DATABASE_URL, max: 5, idleTimeoutMillis: 10_000 });
const ROOT = path.dirname(fileURLToPath(import.meta.url));

function assertConfig() {
  for (const key of ["DATABASE_URL", "GITHUB_CLIENT_ID", "GITHUB_CLIENT_SECRET", "PUBLIC_BASE_URL", "ALLOWED_ORIGIN", "CREDENTIAL_ENCRYPTION_KEY"]) {
    if (!process.env[key]) throw new Error(`Missing required configuration: ${key}`);
  }
  if (!/^[a-f0-9]{64}$/i.test(process.env.CREDENTIAL_ENCRYPTION_KEY)) throw new Error("CREDENTIAL_ENCRYPTION_KEY must be 32-byte hex.");
  const origin = new URL(ORIGIN);
  if (origin.origin !== ORIGIN || origin.protocol !== "https:") throw new Error("ALLOWED_ORIGIN must be an exact HTTPS origin.");
  const base = new URL(BASE_URL);
  if (base.protocol !== "https:") throw new Error("PUBLIC_BASE_URL must use HTTPS.");
}

function parseCookies(header = "") {
  return Object.fromEntries(header.split(";").map((part) => part.trim()).filter(Boolean).map((part) => {
    const index = part.indexOf("=");
    return index < 0 ? [part, ""] : [part.slice(0, index), decodeURIComponent(part.slice(index + 1))];
  }));
}
function cookie(name, value, { httpOnly = true, maxAge = SESSION_TTL_HOURS * 3600 } = {}) {
  return `${name}=${encodeURIComponent(value)}; Path=/; Max-Age=${maxAge}; Secure; SameSite=${COOKIE_SAMESITE}${httpOnly ? "; HttpOnly" : ""}`;
}
function json(res, status, data, headers = {}) {
  res.writeHead(status, { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store", ...headers });
  res.end(JSON.stringify(data));
}
function redirect(res, location, headers = {}) {
  res.writeHead(302, { Location: location, "Cache-Control": "no-store", ...headers });
  res.end();
}
async function readJson(req) {
  let size = 0;
  const chunks = [];
  for await (const chunk of req) {
    size += chunk.length;
    if (size > MAX_BODY_BYTES) throw Object.assign(new Error("Request body too large."), { status: 413 });
    chunks.push(chunk);
  }
  try { return JSON.parse(Buffer.concat(chunks).toString("utf8")); }
  catch { throw Object.assign(new Error("Invalid JSON body."), { status: 400 }); }
}
function checkOrigin(req) {
  if (req.headers.origin !== ORIGIN) throw Object.assign(new Error("Origin not allowed."), { status: 403 });
}
function csrf(req, session, cookies) {
  const token = req.headers["x-csrf-token"];
  if (!token || !cookies["__Host-omni_csrf"] || !safeEqual(token, cookies["__Host-omni_csrf"]) || !safeEqual(sha256(token), session.csrf_hash)) {
    throw Object.assign(new Error("CSRF validation failed."), { status: 403 });
  }
}
async function currentSession(req) {
  const cookies = parseCookies(req.headers.cookie);
  const raw = cookies["__Host-omni_session"];
  if (!raw) return null;
  const result = await pool.query(
    `SELECT s.token_hash, s.csrf_hash, s.user_id, u.github_login, u.github_email, u.avatar_url
     FROM cp_sessions s JOIN cp_users u ON u.id=s.user_id
     WHERE s.token_hash=$1 AND s.expires_at>now()`,
    [sha256(raw)],
  );
  return result.rows[0] || null;
}
async function audit(userId, action, resourceType, resourceId, metadata = {}) {
  await pool.query(
    "INSERT INTO cp_audit_events(user_id,action,resource_type,resource_id,metadata) VALUES($1,$2,$3,$4,$5)",
    [userId, action, resourceType, resourceId, metadata],
  );
}
async function connectionFor(userId, provider) {
  const result = await pool.query("SELECT * FROM cp_provider_connections WHERE user_id=$1 AND provider=$2", [userId, provider]);
  const row = result.rows[0];
  if (!row) throw Object.assign(new Error(`Connect your ${provider} account first.`), { status: 409 });
  return { ...row, token: decryptSecret(row.encrypted_secret) };
}
async function startGithub(res) {
  const state = randomToken(32);
  await pool.query("INSERT INTO cp_oauth_states(state_hash,expires_at) VALUES($1,now()+interval '10 minutes')", [sha256(state)]);
  const url = new URL("https://github.com/login/oauth/authorize");
  url.searchParams.set("client_id", process.env.GITHUB_CLIENT_ID);
  url.searchParams.set("redirect_uri", new URL("/auth/github/callback", BASE_URL).toString());
  url.searchParams.set("scope", "read:user user:email");
  url.searchParams.set("state", state);
  redirect(res, url.toString(), { "Set-Cookie": cookie("__Host-omni_oauth_state", state, { maxAge: 600 }) });
}
async function finishGithub(req, res, url) {
  const state = url.searchParams.get("state") || "";
  const code = url.searchParams.get("code") || "";
  const cookies = parseCookies(req.headers.cookie);
  if (!state || !code || !safeEqual(state, cookies["__Host-omni_oauth_state"] || "")) throw Object.assign(new Error("Invalid OAuth state."), { status: 400 });
  const consumed = await pool.query("DELETE FROM cp_oauth_states WHERE state_hash=$1 AND expires_at>now() RETURNING state_hash", [sha256(state)]);
  if (!consumed.rowCount) throw Object.assign(new Error("OAuth state expired or was already used."), { status: 400 });
  const tokenResponse = await fetch("https://github.com/login/oauth/access_token", {
    method: "POST",
    headers: { Accept: "application/json", "Content-Type": "application/json" },
    body: JSON.stringify({ client_id: process.env.GITHUB_CLIENT_ID, client_secret: process.env.GITHUB_CLIENT_SECRET, code, redirect_uri: new URL("/auth/github/callback", BASE_URL).toString() }),
    signal: AbortSignal.timeout(15_000),
  });
  const tokenData = await tokenResponse.json();
  if (!tokenResponse.ok || !tokenData.access_token) throw new Error("GitHub OAuth token exchange failed.");
  const profileResponse = await fetch("https://api.github.com/user", {
    headers: { Authorization: `Bearer ${tokenData.access_token}`, Accept: "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28" },
    signal: AbortSignal.timeout(15_000),
  });
  const profile = await profileResponse.json();
  if (!profileResponse.ok || !Number.isSafeInteger(profile.id) || !profile.login) throw new Error("GitHub profile lookup failed.");
  const user = await pool.query(
    `INSERT INTO cp_users(github_id,github_login,avatar_url)
     VALUES($1,$2,$3)
     ON CONFLICT(github_id) DO UPDATE SET github_login=EXCLUDED.github_login,avatar_url=EXCLUDED.avatar_url,updated_at=now()
     RETURNING id`,
    [profile.id, profile.login, profile.avatar_url || null],
  );
  const sessionToken = randomToken(32);
  const csrfToken = randomToken(32);
  await pool.query(
    "INSERT INTO cp_sessions(token_hash,user_id,csrf_hash,expires_at) VALUES($1,$2,$3,now()+($4 * interval '1 hour'))",
    [sha256(sessionToken), user.rows[0].id, sha256(csrfToken), SESSION_TTL_HOURS],
  );
  await audit(user.rows[0].id, "auth.github.login", "user", user.rows[0].id);
  redirect(res, new URL(APP_RETURN_PATH, ORIGIN).toString(), {
    "Set-Cookie": [
      cookie("__Host-omni_session", sessionToken),
      cookie("__Host-omni_csrf", csrfToken, { httpOnly: false }),
      cookie("__Host-omni_oauth_state", "", { maxAge: 0 }),
    ],
  });
}

async function route(req, res) {
  const url = new URL(req.url, BASE_URL);
  const cookies = parseCookies(req.headers.cookie);
  if (url.pathname === "/healthz" && req.method === "GET") return json(res, 200, { ok: true });
  if (url.pathname === "/auth/github" && req.method === "GET") return startGithub(res);
  if (url.pathname === "/auth/github/callback" && req.method === "GET") return finishGithub(req, res, url);

  if (url.pathname === "/agent/enroll" && req.method === "POST") {
    const body = await readJson(req);
    if (typeof body.code !== "string" || typeof body.name !== "string" || body.name.length < 1 || body.name.length > 120 ||
        typeof body.platform !== "string" || body.platform.length > 80) return json(res, 400, { error: "Agent enrollment payload is invalid." });
    const client = await pool.connect();
    try {
      await client.query("BEGIN");
      const selected = await client.query(
        "SELECT * FROM cp_agent_enrollments WHERE code_hash=$1 AND expires_at>now() AND consumed_at IS NULL FOR UPDATE",
        [sha256(body.code)],
      );
      const enrollment = selected.rows[0];
      if (!enrollment) {
        await client.query("ROLLBACK");
        return json(res, 401, { error: "Enrollment code is invalid, expired or already used." });
      }
      const token = randomToken(32);
      const created = await client.query(
        "INSERT INTO cp_local_agents(user_id,name,platform,token_hash) VALUES($1,$2,$3,$4) RETURNING id",
        [enrollment.user_id, body.name.trim(), body.platform, sha256(token)],
      );
      await client.query("UPDATE cp_agent_enrollments SET consumed_at=now() WHERE id=$1", [enrollment.id]);
      await client.query("COMMIT");
      return json(res, 201, { agentId: created.rows[0].id, agentToken: token });
    } catch (error) {
      await client.query("ROLLBACK").catch(() => {});
      throw error;
    } finally { client.release(); }
  }
  if (url.pathname === "/agent/heartbeat" && req.method === "POST") {
    const bearer = (req.headers.authorization || "").replace(/^Bearer\s+/i, "");
    if (!bearer) return json(res, 401, { error: "Agent token required." });
    const updated = await pool.query(
      "UPDATE cp_local_agents SET last_seen_at=now() WHERE token_hash=$1 AND revoked_at IS NULL RETURNING id",
      [sha256(bearer)],
    );
    if (!updated.rowCount) return json(res, 401, { error: "Agent token is invalid or revoked." });
    return json(res, 200, { ok: true, agentId: updated.rows[0].id, serverTime: new Date().toISOString() });
  }
  const session = await currentSession(req);
  if (!session) return json(res, 401, { error: "Sign in with GitHub to continue." });
  if (url.pathname === "/api/me" && req.method === "GET") {
    return json(res, 200, { user: { id: session.user_id, githubLogin: session.github_login, email: session.github_email, avatarUrl: session.avatar_url } });
  }
  if (url.pathname.startsWith("/api/")) {
    checkOrigin(req);
    if (!["GET", "HEAD", "OPTIONS"].includes(req.method)) csrf(req, session, cookies);
  }
  if (url.pathname === "/api/agents" && req.method === "GET") {
    const result = await pool.query(
      "SELECT id,name,platform,last_seen_at,created_at FROM cp_local_agents WHERE user_id=$1 AND revoked_at IS NULL ORDER BY created_at DESC",
      [session.user_id],
    );
    return json(res, 200, { agents: result.rows });
  }
  if (url.pathname === "/api/agents/enrollments" && req.method === "POST") {
    const code = randomToken(24);
    const result = await pool.query(
      "INSERT INTO cp_agent_enrollments(user_id,code_hash,expires_at) VALUES($1,$2,now()+interval '10 minutes') RETURNING id,expires_at",
      [session.user_id, sha256(code)],
    );
    await audit(session.user_id, "agent.enrollment.create", "agent_enrollment", result.rows[0].id);
    return json(res, 201, { enrollmentCode: code, expiresAt: result.rows[0].expires_at, command: "node provisioner/agent/runner.mjs" });
  }
  const revokeAgent = url.pathname.match(/^\/api\/agents\/([0-9a-f-]{36})\/revoke$/i);
  if (revokeAgent && req.method === "POST") {
    const result = await pool.query(
      "UPDATE cp_local_agents SET revoked_at=now() WHERE id=$1 AND user_id=$2 AND revoked_at IS NULL RETURNING id",
      [revokeAgent[1], session.user_id],
    );
    if (!result.rowCount) return json(res, 404, { error: "Agent not found." });
    await audit(session.user_id, "agent.revoke", "local_agent", revokeAgent[1]);
    return json(res, 200, { revoked: true });
  }
  if (url.pathname === "/api/connections" && req.method === "GET") {
    const result = await pool.query("SELECT id,provider,account_label,created_at,updated_at FROM cp_provider_connections WHERE user_id=$1 ORDER BY provider", [session.user_id]);
    return json(res, 200, { connections: result.rows });
  }
  if (url.pathname === "/api/connections" && req.method === "POST") {
    const body = await readJson(req);
    const provider = body.provider;
    if (!["render", "neon", "supabase", "hostinger"].includes(provider)) return json(res, 400, { error: "Unsupported provider." });
    const validated = await validateProviderToken(provider, body.apiToken);
    const envelope = encryptSecret(body.apiToken);
    const saved = await pool.query(
      `INSERT INTO cp_provider_connections(user_id,provider,account_label,encrypted_secret)
       VALUES($1,$2,$3,$4)
       ON CONFLICT(user_id,provider) DO UPDATE SET account_label=EXCLUDED.account_label,encrypted_secret=EXCLUDED.encrypted_secret,updated_at=now()
       RETURNING id,provider,account_label,created_at,updated_at`,
      [session.user_id, provider, validated.accountLabel, envelope],
    );
    await audit(session.user_id, "provider.connect", "provider_connection", saved.rows[0].id, { provider, resources: validated.resources });
    return json(res, 201, { connection: saved.rows[0], resources: validated.resources });
  }
  if (url.pathname === "/api/logout" && req.method === "POST") {
    await pool.query("DELETE FROM cp_sessions WHERE token_hash=$1", [session.token_hash]);
    return json(res, 200, { ok: true }, { "Set-Cookie": [
      cookie("__Host-omni_session", "", { maxAge: 0 }),
      cookie("__Host-omni_csrf", "", { httpOnly: false, maxAge: 0 })
    ] });
  }
  const resourceMatch = url.pathname.match(/^\/api\/connections\/(render|neon|supabase|hostinger)\/resources$/);
  if (resourceMatch && req.method === "GET") {
    const connection = await connectionFor(session.user_id, resourceMatch[1]);
    return json(res, 200, { resources: await listProviderResources(connection.provider, connection.token) });
  }
  if (url.pathname === "/api/deployments/plan" && req.method === "POST") {
    const body = await readJson(req);
    if (body.templateId !== "render-neon" || !body.renderOwnerId) return json(res, 400, { error: "Select the Render + Neon preset and a Render workspace." });
    const render = await connectionFor(session.user_id, "render");
    const neon = await connectionFor(session.user_id, "neon");
    const renderResources = await listProviderResources("render", render.token);
    if (!renderResources.some((resource) => resource.id === body.renderOwnerId)) return json(res, 400, { error: "The selected Render workspace is not accessible through this connection." });
    if (body.createNeonProject) {
      if (typeof body.neonProjectName !== "string" || !/^[a-zA-Z0-9][a-zA-Z0-9 _-]{2,60}$/.test(body.neonProjectName) ||
          typeof body.neonRegionId !== "string" || !/^aws-[a-z0-9-]+$/.test(body.neonRegionId)) {
        return json(res, 400, { error: "Provide a valid new Neon project name and AWS region ID." });
      }
    } else {
      const projects = await listProviderResources("neon", neon.token);
      if (!projects.some((resource) => resource.id === body.neonProjectId)) return json(res, 400, { error: "The selected Neon project is not accessible through this connection." });
    }
    const branch = body.branch || "feature/render-free-deployment";
    if (typeof branch !== "string" || !/^[A-Za-z0-9._/-]{1,120}$/.test(branch) || branch.includes("..")) return json(res, 400, { error: "The Git branch name is invalid." });
    const renderPlan = body.renderPlan || "free";
    const renderRegion = body.renderRegion || "oregon";
    if (renderPlan !== "free") return json(res, 400, { error: "This initial preset only provisions the Render Free plan. Paid plans require a separate explicit product flow." });
    if (!["oregon","frankfurt","singapore","ohio","virginia"].includes(renderRegion)) return json(res, 400, { error: "Unsupported Render region." });
    const serviceName = String(body.serviceName || `omniroute-${session.github_login.toLowerCase().replace(/[^a-z0-9-]/g,"-")}`);
    if (!/^[a-z0-9][a-z0-9-]{2,49}$/.test(serviceName)) return json(res, 400, { error: "Service name must be 3-50 lowercase letters, numbers or hyphens." });
    const input = {
      templateId: "render-neon", renderOwnerId: body.renderOwnerId,
      neonProjectId: body.createNeonProject ? null : body.neonProjectId,
      neonBranchId: null,
      createNeonProject: Boolean(body.createNeonProject),
      neonProjectName: body.neonProjectName || null, neonRegionId: body.neonRegionId || null,
      serviceName: String(body.serviceName || `omniroute-${session.github_login.toLowerCase().replace(/[^a-z0-9-]/g,"-")}`).slice(0, 50),
      branch, renderRegion: body.renderRegion || "oregon", renderPlan: body.renderPlan || "free",
      repo: "https://github.com/michaelkage/OmniRoute"
    };
    const token = randomToken(32);
    const result = await pool.query(
      "INSERT INTO cp_deployment_plans(user_id,token_hash,input,expires_at) VALUES($1,$2,$3,now()+interval '10 minutes') RETURNING id,expires_at",
      [session.user_id, sha256(token), input],
    );
    await audit(session.user_id, "deployment.plan", "deployment_plan", result.rows[0].id, { templateId: input.templateId });
    return json(res, 201, { plan: {
      id: result.rows[0].id, confirmationToken: token, expiresAt: result.rows[0].expires_at,
      actions: [
        { action: input.createNeonProject ? "create" : "reuse", provider: "neon", resource: input.createNeonProject ? input.neonProjectName : input.neonProjectId },
        { action: "create", provider: "render", resource: input.serviceName },
        { action: "configure", provider: "render", resource: "DATABASE_URL and application secrets" }
      ],
      permissions: ["Neon project read; project creation only when selected", "Render workspace read and web-service create", "Render service environment-variable write"],
      limitations: ["This preview provisions Neon Postgres and the Render web service only. Neon Object Storage, the migration Function and scheduled cleanup are not provisioned by this preset yet."],
      destructive: false
    }});
  }
  if (url.pathname === "/api/deployments" && req.method === "POST") {
    const body = await readJson(req);
    const key = req.headers["idempotency-key"];
    if (typeof key !== "string" || !/^[a-zA-Z0-9._:-]{16,128}$/.test(key)) return json(res, 400, { error: "Supply a unique Idempotency-Key header (16-128 safe characters)." });
    const prior = await pool.query("SELECT * FROM cp_deployments WHERE user_id=$1 AND idempotency_key=$2", [session.user_id, key]);
    if (prior.rowCount) return json(res, 200, { deployment: prior.rows[0], replayed: true });
    if (typeof body.planId !== "string" || typeof body.confirmationToken !== "string") return json(res, 400, { error: "Create and review a deployment plan before confirming provisioning." });
    const client = await pool.connect();
    let created;
    let planInput;
    try {
      await client.query("BEGIN");
      const selected = await client.query(
        "SELECT * FROM cp_deployment_plans WHERE id=$1 AND user_id=$2 AND expires_at>now() AND consumed_at IS NULL FOR UPDATE",
        [body.planId, session.user_id],
      );
      const planRow = selected.rows[0];
      if (!planRow || !safeEqual(sha256(body.confirmationToken), planRow.token_hash)) {
        await client.query("ROLLBACK");
        return json(res, 409, { error: "Deployment approval is invalid, expired or already used. Generate a fresh plan." });
      }
      planInput = planRow.input;
      await client.query("UPDATE cp_deployment_plans SET consumed_at=now() WHERE id=$1", [planRow.id]);
      const inserted = await client.query(
        "INSERT INTO cp_deployments(user_id,idempotency_key,template_id,state,input) VALUES($1,$2,'render-neon','provisioning',$3) RETURNING *",
        [session.user_id, key, planInput],
      );
      created = inserted.rows[0];
      await client.query("COMMIT");
    } catch (error) {
      await client.query("ROLLBACK").catch(() => {});
      throw error;
    } finally {
      client.release();
    }
    const deploymentId = created.id;
    try {
      const render = await connectionFor(session.user_id, "render");
      const neon = await connectionFor(session.user_id, "neon");
      await pool.query("INSERT INTO cp_deployment_steps(deployment_id,step_key,state,attempts,started_at) VALUES($1,'neon-project','running',1,now())", [deploymentId]);
      let projectId = planInput.neonProjectId;
      let branchId = planInput.neonBranchId;
      if (planInput.createNeonProject) {
        const project = await createNeonProject(neon.token, { name: planInput.neonProjectName, regionId: planInput.neonRegionId });
        projectId = project.id;
        branchId = project.default_branch_id;
        await pool.query("UPDATE cp_deployment_steps SET state='completed',result=$2,completed_at=now() WHERE deployment_id=$1 AND step_key='neon-project'", [deploymentId, { projectId, branchId }]);
      } else {
        await pool.query("UPDATE cp_deployment_steps SET state='completed',result=$2,completed_at=now() WHERE deployment_id=$1 AND step_key='neon-project'", [deploymentId, { projectId, branchId, reused: true }]);
      }
      await pool.query("INSERT INTO cp_deployment_steps(deployment_id,step_key,state,attempts,started_at) VALUES($1,'database-connection','running',1,now())", [deploymentId]);
      const databaseUrl = await getNeonConnectionUri(neon.token, projectId, branchId);
      await pool.query("UPDATE cp_deployment_steps SET state='completed',result=$2,completed_at=now() WHERE deployment_id=$1 AND step_key='database-connection'", [deploymentId, { projectId, branchId, configured: true }]);
      await pool.query("INSERT INTO cp_deployment_steps(deployment_id,step_key,state,attempts,started_at) VALUES($1,'render-service','running',1,now())", [deploymentId]);
      const serviceName = String(planInput.serviceName).slice(0, 50);
      const initialPassword = randomToken(24);
      const env = {
        NODE_ENV: "production",
        HOSTNAME: "0.0.0.0",
        DATA_DIR: "/tmp/omniroute-data",
        REQUIRE_API_KEY: "true",
        OMNIROUTE_MEMORY_MB: "192",
        NODE_OPTIONS: "--max-old-space-size=256",
        OMNI_MAX_CONCURRENT_CONNECTIONS: "4",
        OMNIROUTE_DISABLE_BACKGROUND_SERVICES: "1",
        OMNIROUTE_DISABLE_STARTUP_MODEL_CATALOG_WARMUP: "1",
        OMNIROUTE_DISABLE_CREDENTIAL_HEALTH_CHECK: "1",
        DATABASE_URL: databaseUrl,
        OMNIROUTE_NEON_PERSISTENCE: "1",
        OMNIROUTE_NEON_SNAPSHOT_INTERVAL_MS: "600000",
        OMNIROUTE_NEON_SNAPSHOT_RETENTION: "3",
        OMNIROUTE_NEON_MAX_SNAPSHOT_BYTES: "67108864",
        OMNIROUTE_NEON_HELPER_MEMORY_MB: "64",
        JWT_SECRET: randomToken(48),
        API_KEY_SECRET: randomToken(48),
        INITIAL_PASSWORD: initialPassword,
      };
      const service = await createRenderService(render.token, {
        name: serviceName,
        ownerId: planInput.renderOwnerId,
        repo: "https://github.com/michaelkage/OmniRoute",
        branch: planInput.branch,
        region: planInput.renderRegion,
        plan: planInput.renderPlan,
        env,
      });
      const result = {
        projectId,
        branchId,
        renderServiceId: service?.service?.id || service?.id,
        renderDeployId: service?.deployId || null,
        applicationUrl: service?.service?.serviceDetails?.url || null,
      };
      await pool.query(
        "UPDATE cp_deployment_steps SET state='completed',result=$2,completed_at=now() WHERE deployment_id=$1 AND step_key='render-service'",
        [deploymentId, result],
      );
      await pool.query(
        "UPDATE cp_deployments SET state='deploying',resources=$2,initial_password_envelope=$3,updated_at=now() WHERE id=$1",
        [deploymentId, result, encryptSecret(initialPassword)],
      );
      await audit(session.user_id, "deployment.provision", "deployment", deploymentId, { templateId: "render-neon", projectId, renderServiceId: result.renderServiceId });
      return json(res, 202, { deployment: { id: deploymentId, state: "deploying", ...result } });
    } catch (error) {
      await pool.query("UPDATE cp_deployment_steps SET state='failed',error_code=$2,completed_at=now() WHERE deployment_id=$1 AND state='running'", [deploymentId, String(error.providerCode || error.message || "provider_error").slice(0, 120)]);
      await pool.query("UPDATE cp_deployments SET state='failed',error_code=$2,updated_at=now() WHERE id=$1", [deploymentId, String(error.providerCode || "provisioning_failed").slice(0, 120)]);
      await audit(session.user_id, "deployment.failed", "deployment", deploymentId);
      throw error;
    }
  }
  const passwordMatch = url.pathname.match(/^\/api\/deployments\/([0-9a-f-]{36})\/initial-password$/i);
  if (passwordMatch && req.method === "POST") {
    const client = await pool.connect();
    try {
      await client.query("BEGIN");
      const selected = await client.query(
        "SELECT initial_password_envelope FROM cp_deployments WHERE id=$1 AND user_id=$2 AND initial_password_revealed_at IS NULL FOR UPDATE",
        [passwordMatch[1], session.user_id],
      );
      const envelope = selected.rows[0]?.initial_password_envelope;
      if (!envelope) {
        await client.query("ROLLBACK");
        return json(res, 409, { error: "The initial password has already been revealed or is unavailable. Reset it through your hosting provider." });
      }
      await client.query(
        "UPDATE cp_deployments SET initial_password_envelope=NULL,initial_password_revealed_at=now() WHERE id=$1",
        [passwordMatch[1]],
      );
      await client.query("COMMIT");
      return json(res, 200, { initialPassword: decryptSecret(envelope) });
    } catch (error) {
      await client.query("ROLLBACK").catch(() => {});
      throw error;
    } finally { client.release(); }
  }
  const deploymentMatch = url.pathname.match(/^\/api\/deployments\/([0-9a-f-]{36})$/i);
  if (deploymentMatch && req.method === "GET") {
    let result = await pool.query("SELECT id,template_id,state,resources,error_code,created_at,updated_at FROM cp_deployments WHERE id=$1 AND user_id=$2", [deploymentMatch[1], session.user_id]);
    if (!result.rowCount) return json(res, 404, { error: "Deployment not found." });
    const deployment = result.rows[0];
    if (["deploying", "verifying"].includes(deployment.state) && deployment.resources?.renderServiceId && deployment.resources?.renderDeployId) {
      try {
        const render = await connectionFor(session.user_id, "render");
        const deploy = await getRenderDeploy(render.token, deployment.resources.renderServiceId, deployment.resources.renderDeployId);
        const terminalFailure = ["build_failed", "update_failed", "pre_deploy_failed", "canceled"].includes(deploy.status);
        if (terminalFailure) {
          await pool.query("UPDATE cp_deployments SET state='failed',error_code=$2,updated_at=now() WHERE id=$1", [deployment.id, deploy.status]);
        } else if (deploy.status === "live") {
          const service = await getRenderService(render.token, deployment.resources.renderServiceId);
          const appUrl = service?.serviceDetails?.url || deployment.resources.applicationUrl;
          let healthy = false;
          if (typeof appUrl === "string") {
            const parsed = new URL(appUrl);
            if (parsed.protocol === "https:" && parsed.hostname.endsWith(".onrender.com")) {
              try {
                const health = await fetch(new URL("/api/health", parsed), { signal: AbortSignal.timeout(5_000) });
                healthy = health.ok;
              } catch { healthy = false; }
            }
          }
          const nextState = healthy ? "completed" : "verifying";
          await pool.query(
            "UPDATE cp_deployments SET state=$2,resources=resources || $3::jsonb,updated_at=now() WHERE id=$1",
            [deployment.id, nextState, { deployStatus: deploy.status, applicationUrl: appUrl || null, healthVerified: healthy }],
          );
        } else {
          await pool.query(
            "UPDATE cp_deployments SET resources=resources || $2::jsonb,updated_at=now() WHERE id=$1",
            [deployment.id, { deployStatus: deploy.status }],
          );
        }
        result = await pool.query("SELECT id,template_id,state,resources,error_code,created_at,updated_at FROM cp_deployments WHERE id=$1 AND user_id=$2", [deployment.id, session.user_id]);
      } catch {
        // Provider polling is best-effort; persisted deployment state remains authoritative.
      }
    }
    return json(res, 200, { deployment: result.rows[0] });
  }
  return json(res, 404, { error: "Not found." });
}

async function main() {
  assertConfig();
  await pool.query(await fs.readFile(path.join(ROOT, "schema.sql"), "utf8"));
  const server = http.createServer((req, res) => {
    const origin = req.headers.origin;
    if (origin === ORIGIN) {
      res.setHeader("Access-Control-Allow-Origin", ORIGIN);
      res.setHeader("Access-Control-Allow-Credentials", "true");
      res.setHeader("Access-Control-Allow-Headers", "Content-Type, X-CSRF-Token, Idempotency-Key");
      res.setHeader("Access-Control-Allow-Methods", "GET,POST,OPTIONS");
      res.setHeader("Vary", "Origin");
    }
    if (req.method === "OPTIONS") {
      if (origin !== ORIGIN) return json(res, 403, { error: "Origin not allowed." });
      res.writeHead(204); return res.end();
    }
    route(req, res).catch((error) => {
      if (!res.headersSent) json(res, error.status || 500, { error: error.status ? error.message : "Control plane request failed." });
      else res.destroy();
      if (!error.status) process.stderr.write(`[control-plane] ${error.message}\n`);
    });
  });
  server.listen(PORT, "0.0.0.0");
  const shutdown = async () => { server.close(); await pool.end(); process.exit(0); };
  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
}
main().catch((error) => { process.stderr.write(`[control-plane] startup failed: ${error.message}\n`); process.exit(1); });
