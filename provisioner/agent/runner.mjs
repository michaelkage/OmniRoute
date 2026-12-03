#!/usr/bin/env node
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { randomUUID } from "node:crypto";

const API = process.env.OMNIROUTE_CONTROL_PLANE_URL?.replace(/\/$/, "");
const ENROLLMENT_CODE = process.env.OMNIROUTE_AGENT_ENROLLMENT_CODE;
const STATE_FILE = path.resolve(process.env.OMNIROUTE_AGENT_STATE_FILE ||
  path.join(os.homedir(), ".config", "omniroute", "agent.json"));
const INTERVAL_MS = 60_000;

if (!API || new URL(API).protocol !== "https:") throw new Error("OMNIROUTE_CONTROL_PLANE_URL must be an HTTPS URL.");
async function request(route, options = {}) {
  const response = await fetch(API + route, {
    ...options,
    signal: AbortSignal.timeout(15_000),
    headers: { "Content-Type": "application/json", ...options.headers },
  });
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(body.error || `Control plane returned HTTP ${response.status}`);
  return body;
}
async function readState() {
  try { return JSON.parse(await fs.readFile(STATE_FILE, "utf8")); }
  catch { return null; }
}
async function writeState(state) {
  await fs.mkdir(path.dirname(STATE_FILE), { recursive: true, mode: 0o700 });
  const temp = STATE_FILE + "." + randomUUID() + ".tmp";
  await fs.writeFile(temp, JSON.stringify(state), { mode: 0o600, flag: "wx" });
  await fs.rename(temp, STATE_FILE);
  await fs.chmod(STATE_FILE, 0o600);
}
async function enroll() {
  if (!ENROLLMENT_CODE) throw new Error("Set OMNIROUTE_AGENT_ENROLLMENT_CODE for first enrollment.");
  const result = await request("/agent/enroll", {
    method: "POST",
    body: JSON.stringify({
      code: ENROLLMENT_CODE,
      name: process.env.OMNIROUTE_AGENT_NAME || os.hostname(),
      platform: `${process.platform}-${process.arch}`,
    }),
  });
  const state = { agentId: result.agentId, token: result.agentToken, createdAt: new Date().toISOString() };
  await writeState(state);
  return state;
}
async function heartbeat(state) {
  await request("/agent/heartbeat", {
    method: "POST",
    headers: { Authorization: `Bearer ${state.token}` },
    body: "{}",
  });
}
async function main() {
  let state = await readState();
  if (!state?.token) state = await enroll();
  await heartbeat(state);
  console.log(`OmniRoute local agent enrolled: ${state.agentId}. Outbound heartbeat active; no inbound ports are opened.`);
  const timer = setInterval(() => {
    heartbeat(state).catch((error) => process.stderr.write(`[omniroute-agent] heartbeat failed: ${error.message}\n`));
  }, INTERVAL_MS);
  timer.unref?.();
  const stop = () => { clearInterval(timer); process.exit(0); };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}
main().catch((error) => { process.stderr.write(`[omniroute-agent] ${error.message}\n`); process.exit(1); });
