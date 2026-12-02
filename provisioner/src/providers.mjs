const RENDER_API = "https://api.render.com/v1";
const NEON_API = "https://console.neon.tech/api/v2";
const SUPABASE_API = "https://api.supabase.com";
const HOSTINGER_API = "https://developers.hostinger.com";

async function providerRequest(base, token, path, options = {}) {
  const response = await fetch(new URL(`${base}${path}`), {
    ...options,
    signal: AbortSignal.timeout(20_000),
    headers: {
      Accept: "application/json",
      Authorization: `Bearer ${token}`,
      ...(options.body ? { "Content-Type": "application/json" } : {}),
      ...options.headers,
    },
  });
  const body = await response.json().catch(() => null);
  if (!response.ok) {
    const error = new Error(`Provider request failed with HTTP ${response.status}.`);
    error.status = response.status;
    error.providerCode = body?.code || body?.message || "provider_error";
    throw error;
  }
  return body;
}

export async function validateProviderToken(provider, token) {
  if (typeof token !== "string" || token.length < 12 || token.length > 4096) {
    throw new Error("Provider API token length is invalid.");
  }
  if (provider === "render") {
    const data = await providerRequest(RENDER_API, token, "/owners?limit=100");
    const owners = Array.isArray(data) ? data : data?.owners || [];
    if (!owners.length) throw new Error("The Render token is valid but has no accessible workspaces.");
    return { accountLabel: owners[0]?.owner?.name || owners[0]?.name || "Render account", resources: owners.length };
  }
  if (provider === "neon") {
    const data = await providerRequest(NEON_API, token, "/projects?limit=10");
    return { accountLabel: "Neon account", resources: (data?.projects || []).length };
  }
  if (provider === "supabase") {
    const data = await providerRequest(SUPABASE_API, token, "/v1/projects");
    const projects = Array.isArray(data) ? data : [];
    return { accountLabel: "Supabase account", resources: projects.length };
  }
  if (provider === "hostinger") {
    const data = await providerRequest(HOSTINGER_API, token, "/api/vps/v1/virtual-machines");
    const machines = Array.isArray(data) ? data : data?.data || [];
    return { accountLabel: "Hostinger account", resources: machines.length };
  }
  throw new Error("Unsupported provider. Supported providers are Render, Neon, Supabase and Hostinger VPS.");
}

export async function listProviderResources(provider, token) {
  if (provider === "render") {
    const data = await providerRequest(RENDER_API, token, "/owners?limit=100");
    return (Array.isArray(data) ? data : data?.owners || []).map((entry) => ({
      id: entry.owner?.id || entry.id,
      name: entry.owner?.name || entry.name || "Render workspace",
      type: entry.owner?.type || entry.type || "workspace",
    })).filter((entry) => entry.id);
  }
  if (provider === "neon") {
    const data = await providerRequest(NEON_API, token, "/projects?limit=100");
    return (data.projects || []).map((project) => ({
      id: project.id, name: project.name || project.id, region: project.region_id, createdAt: project.created_at,
    }));
  }
  if (provider === "supabase") {
    const data = await providerRequest(SUPABASE_API, token, "/v1/projects");
    return (Array.isArray(data) ? data : []).map((project) => ({
      id: project.ref || project.id, name: project.name || project.ref, region: project.region, status: project.status,
    })).filter((project) => project.id);
  }
  if (provider === "hostinger") {
    const data = await providerRequest(HOSTINGER_API, token, "/api/vps/v1/virtual-machines");
    return (Array.isArray(data) ? data : data?.data || []).map((vm) => ({
      id: String(vm.id), name: vm.hostname || vm.name || `VPS ${vm.id}`,
      ipAddress: vm.ip_address || vm.ipAddress || null, state: vm.state || vm.status || "unknown",
    })).filter((vm) => vm.id);
  }
  throw new Error("Unsupported provider.");
}

export async function createNeonProject(token, { name, regionId }) {
  const data = await providerRequest(NEON_API, token, "/projects", {
    method: "POST",
    body: JSON.stringify({ project: { name, region_id: regionId, pg_version: 17 } }),
  });
  if (!data?.project?.id) throw new Error("Neon did not return a project ID.");
  return data.project;
}

export async function getNeonConnectionUri(token, projectId, branchId) {
  const query = new URLSearchParams({
    database_name: "neondb",
    role_name: "neondb_owner",
    pooled: "true",
  });
  if (branchId) query.set("branch_id", branchId);
  const data = await providerRequest(NEON_API, token, `/projects/${encodeURIComponent(projectId)}/connection_uri?${query}`);
  if (typeof data?.uri !== "string" || !data.uri.startsWith("postgresql://")) {
    throw new Error("Neon did not return a PostgreSQL connection URI.");
  }
  return data.uri;
}

export async function createRenderService(token, config) {
  return providerRequest(RENDER_API, token, "/services", {
    method: "POST",
    body: JSON.stringify({
      type: "web_service",
      name: config.name,
      ownerId: config.ownerId,
      repo: config.repo,
      branch: config.branch,
      autoDeployTrigger: "off",
      serviceDetails: {
        runtime: "docker",
        plan: config.plan || "free",
        region: config.region || "oregon",
        dockerfilePath: "./Dockerfile.render",
        dockerContext: ".",
        healthCheckPath: "/api/health",
      },
      envVars: Object.entries(config.env).map(([key, value]) => ({ key, value })),
    }),
  });
}

export async function getRenderDeploy(token, serviceId, deployId) {
  return providerRequest(RENDER_API, token,
    `/services/${encodeURIComponent(serviceId)}/deploys/${encodeURIComponent(deployId)}`);
}

export async function getRenderService(token, serviceId) {
  return providerRequest(RENDER_API, token, `/services/${encodeURIComponent(serviceId)}`);
}
