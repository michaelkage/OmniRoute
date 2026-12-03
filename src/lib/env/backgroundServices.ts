const TRUTHY_ENV_VALUES = new Set(["1", "true", "yes", "on"]);

/**
 * Whether optional schedulers and background services are disabled.
 *
 * OMNIROUTE_LOW_MEMORY_MODE is a deployment profile for small containers:
 * it keeps the request-serving API, authentication, SQLite and routing online,
 * but opts out of non-essential schedulers and catalog warmup. It is an alias
 * for the existing background-services switch so every scheduler has one
 * consistent policy.
 */
export function isBackgroundServicesDisabled(env: NodeJS.ProcessEnv = process.env): boolean {
  const lowMemoryMode = (env.OMNIROUTE_LOW_MEMORY_MODE ?? "").trim().toLowerCase();
  if (TRUTHY_ENV_VALUES.has(lowMemoryMode)) return true;
  const raw = env.OMNIROUTE_DISABLE_BACKGROUND_SERVICES;
  if (!raw) return false;
  return TRUTHY_ENV_VALUES.has(raw.trim().toLowerCase());
}
