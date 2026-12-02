import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { packInstallDir } from "./optionalPacks.ts";

type PlaywrightCore = typeof import("playwright-core");

// Keep createRequire's anchor statically analyzable. Passing a path.join() result
// to createRequire makes webpack emit a Critical dependency warning for every
// server entry that reaches this optional loader.
const appRequire = createRequire(import.meta.url);

/** Resolve the optional browser pack explicitly: native ESM ignores NODE_PATH. */
export async function loadPlaywrightCore(): Promise<PlaywrightCore> {
  const packRoot = packInstallDir("browser-runtime");
  const nodeModules = path.join(packRoot, "node_modules");
  const member = path.join(nodeModules, "playwright-core", "package.json");
  if (existsSync(member)) {
    // Resolve from the pack's node_modules without constructing createRequire()
    // dynamically. webpackIgnore preserves the runtime-selected pack entry point.
    const resolved = appRequire.resolve("playwright-core", { paths: [nodeModules] });
    return (await import(/* webpackIgnore: true */ pathToFileURL(resolved).href)) as PlaywrightCore;
  }
  try {
    return await import("playwright-core");
  } catch (error) {
    const missing = error as NodeJS.ErrnoException;
    if (
      missing.message?.includes("Cannot find package 'playwright-core'") &&
      (missing.code === "ERR_MODULE_NOT_FOUND" ||
        missing.message.startsWith("Failed to load external module playwright-core:"))
    ) {
      throw new Error(
        "The browser-runtime optional pack is missing. Install it to use browser features."
      );
    }
    throw error;
  }
}
