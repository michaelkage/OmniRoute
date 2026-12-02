import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { packInstallDir } from "./optionalPacks.ts";

type PlaywrightCore = typeof import("playwright-core");

function packageImportEntry(packageJson: {
  exports?: string | Record<string, unknown>;
  module?: string;
  main?: string;
}): string {
  const rootExport = typeof packageJson.exports === "object" && packageJson.exports !== null
    ? packageJson.exports["."]
    : packageJson.exports;
  const conditions = rootExport && typeof rootExport === "object"
    ? rootExport as Record<string, unknown>
    : null;
  const entry = typeof rootExport === "string"
    ? rootExport
    : conditions?.import ??
      (conditions?.node && typeof conditions.node === "object"
        ? (conditions.node as Record<string, unknown>).import
        : undefined) ??
      conditions?.default ??
      packageJson.module ??
      packageJson.main;
  if (typeof entry !== "string" || !entry) {
    throw new Error("The installed playwright-core package has no importable entry point.");
  }
  return entry;
}

/** Resolve the optional browser pack explicitly: native ESM ignores NODE_PATH. */
export async function loadPlaywrightCore(): Promise<PlaywrightCore> {
  const packRoot = packInstallDir("browser-runtime");
  const packageDir = path.join(packRoot, "node_modules", "playwright-core");
  const manifestPath = path.join(packageDir, "package.json");
  if (existsSync(manifestPath)) {
    // Read the package's ESM export and import its absolute file URL at runtime.
    // webpackIgnore is intentional: the package is installed into the optional
    // browser-runtime pack after image build and must not be bundled into routes.
    const packageJson = JSON.parse(readFileSync(manifestPath, "utf8")) as {
      exports?: string | Record<string, unknown>;
      module?: string;
      main?: string;
    };
    const entry = packageImportEntry(packageJson);
    const resolved = path.resolve(packageDir, entry);
    if (!resolved.startsWith(packageDir + path.sep) || !existsSync(resolved)) {
      throw new Error("The browser-runtime pack has an invalid playwright-core entry point.");
    }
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
