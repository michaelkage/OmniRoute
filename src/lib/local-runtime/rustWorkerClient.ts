import { randomUUID } from "node:crypto";
import { spawn, type ChildProcessWithoutNullStreams, type SpawnOptions } from "node:child_process";
import { RustWorkerFrameDecoder, encodeRustWorkerFrame, type RustWorkerRequest, type RustWorkerResponse } from "./rustProtocol.ts";

export type RustWorkerOperation = "ping" | "capabilities" | "cancel" | "generate";

export interface RustWorkerClientOptions {
  executable: string;
  args?: string[];
  cwd?: string;
  /** Values are filtered through the worker environment allowlist; secrets are never inherited. */
  env?: NodeJS.ProcessEnv;
  startupTimeoutMs?: number;
  requestTimeoutMs?: number;
  maxInflight?: number;
  maxStderrBytes?: number;
}

export interface RustWorkerCapabilities {
  backend: string;
  supports_i4: boolean;
  supports_streaming: boolean;
  operations: RustWorkerOperation[];
}

export class RustWorkerError extends Error {
  constructor(message: string, readonly code: string) {
    super(message);
    this.name = "RustWorkerError";
  }
}

interface PendingRequest {
  resolve: (response: RustWorkerResponse) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
  onEvent?: (event: Extract<RustWorkerResponse, { type: "token" }>) => void;
}

const DEFAULT_TIMEOUT_MS = 5_000;
const MAX_TIMEOUT_MS = 120_000;
const DEFAULT_MAX_INFLIGHT = 8;
const MAX_INFLIGHT = 64;
const DEFAULT_STDERR_BYTES = 16 * 1024;
const WORKER_ENV_ALLOWLIST = [
  "PATH", "HOME", "TMPDIR", "TMP", "TEMP", "SYSTEMROOT", "WINDIR",
  "USERPROFILE", "PATHEXT", "LANG", "LC_ALL", "RUST_LOG",
  "OMNIROUTE_RUST_RUNTIME", "OMNIROUTE_RUST_MODEL_DIR", "OMNIROUTE_RUST_LOG_LEVEL",
  "OMNI_MODEL_DIR",
] as const;

function boundedInteger(value: number | undefined, fallback: number, max: number): number {
  if (value === undefined) return fallback;
  if (!Number.isSafeInteger(value) || value < 1 || value > max) {
    throw new RangeError(`value must be an integer between 1 and ${max}`);
  }
  return value;
}

function buildWorkerEnvironment(source: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const key of WORKER_ENV_ALLOWLIST) {
    const value = source[key];
    if (value !== undefined) env[key] = value;
  }
  const modelDirectory = source.OMNI_MODEL_DIR ?? source.OMNIROUTE_RUST_MODEL_DIR;
  if (modelDirectory !== undefined) env.OMNI_MODEL_DIR = modelDirectory;
  return env;
}

/**
 * Owns one optional Rust sidecar process. This client is deliberately not wired
 * into the public chat route: callers must opt in and check advertised operations.
 */
export class RustWorkerClient {
  private child: ChildProcessWithoutNullStreams | undefined;
  private readonly decoder = new RustWorkerFrameDecoder();
  private readonly pending = new Map<string, PendingRequest>();
  private readonly stderrChunks: Buffer[] = [];
  private stderrBytes = 0;
  private sequence = 0;
  private started = false;
  private stopping = false;
  private capabilitiesValue: RustWorkerCapabilities | undefined;
  private readonly startupTimeoutMs: number;
  private readonly requestTimeoutMs: number;
  private readonly maxInflight: number;
  private readonly maxStderrBytes: number;

  constructor(private readonly options: RustWorkerClientOptions) {
    if (!options.executable.trim()) throw new TypeError("Rust worker executable is required");
    this.startupTimeoutMs = boundedInteger(options.startupTimeoutMs, DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS);
    this.requestTimeoutMs = boundedInteger(options.requestTimeoutMs, DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS);
    this.maxInflight = boundedInteger(options.maxInflight, DEFAULT_MAX_INFLIGHT, MAX_INFLIGHT);
    this.maxStderrBytes = boundedInteger(options.maxStderrBytes, DEFAULT_STDERR_BYTES, 1024 * 1024);
  }

  get capabilities(): RustWorkerCapabilities | undefined {
    return this.capabilitiesValue;
  }

  get isRunning(): boolean {
    return Boolean(this.child && this.child.exitCode === null && !this.child.killed);
  }

  get diagnostics(): string {
    return Buffer.concat(this.stderrChunks).toString("utf8");
  }

  async start(): Promise<RustWorkerCapabilities> {
    if (this.started && this.isRunning && this.capabilitiesValue) return this.capabilitiesValue;
    if (this.child || this.stopping) {
      throw new RustWorkerError("Rust worker cannot be restarted after shutdown", "worker_not_restartable");
    }

    const spawnOptions: SpawnOptions = {
      cwd: this.options.cwd,
      env: buildWorkerEnvironment(this.options.env ?? process.env),
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    };
    const child = spawn(this.options.executable, this.options.args ?? ["worker"], spawnOptions);
    this.child = child;

    child.stdout.on("data", (chunk: Buffer | string) => this.onStdout(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)));
    child.stderr.on("data", (chunk: Buffer | string) => this.onStderr(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)));
    child.on("error", (error) => this.failAll(new RustWorkerError(`Rust worker process error: ${error.message}`, "worker_process_error")));
    child.on("close", (code, signal) => {
      this.started = false;
      let closeError: Error;
      try {
        this.decoder.finish();
        closeError = new RustWorkerError(
          `Rust worker exited (code=${String(code)}, signal=${String(signal)})${this.diagnostics ? `: ${this.diagnostics}` : ""}`,
          "worker_exited",
        );
      } catch (error) {
        closeError = new RustWorkerError(
          `Rust worker closed with an incomplete protocol frame: ${error instanceof Error ? error.message : String(error)}`,
          "worker_protocol_error",
        );
      }
      this.failAll(closeError);
    });

    await new Promise<void>((resolve, reject) => {
      const onSpawn = () => { cleanup(); resolve(); };
      const onError = (error: Error) => { cleanup(); reject(new RustWorkerError(error.message, "worker_spawn_failed")); };
      const cleanup = () => {
        child.off("spawn", onSpawn);
        child.off("error", onError);
      };
      child.once("spawn", onSpawn);
      child.once("error", onError);
    });

    try {
      const ping = await this.send({ op: "ping" }, this.startupTimeoutMs, true);
      if (!ping.ok || ping.result?.status !== "ready") {
        throw new RustWorkerError("Rust worker failed its readiness handshake", "worker_not_ready");
      }
      const response = await this.send({ op: "capabilities" }, this.startupTimeoutMs, true);
      if (!response.ok || !response.result) {
        throw new RustWorkerError("Rust worker did not return capabilities", "worker_capabilities_failed");
      }
      const raw = response.result;
      const allowedOperations = new Set<RustWorkerOperation>(["ping", "capabilities", "cancel", "generate"]);
      if (
        typeof raw.backend !== "string" ||
        typeof raw.supports_i4 !== "boolean" ||
        typeof raw.supports_streaming !== "boolean" ||
        !Array.isArray(raw.operations) ||
        raw.operations.some((operation) => typeof operation !== "string" || !allowedOperations.has(operation as RustWorkerOperation))
      ) {
        throw new RustWorkerError("Rust worker capabilities have an invalid shape", "worker_protocol_error");
      }
      this.capabilitiesValue = {
        backend: raw.backend,
        supports_i4: raw.supports_i4,
        supports_streaming: raw.supports_streaming,
        operations: raw.operations as RustWorkerOperation[],
      };
      this.started = true;
      return this.capabilitiesValue;
    } catch (error) {
      this.stop();
      throw error;
    }
  }

  async request(
    operation: Exclude<RustWorkerOperation, "ping" | "capabilities">,
    fields: Record<string, unknown> = {},
    timeoutMs = this.requestTimeoutMs,
  ): Promise<RustWorkerResponse> {
    if (!this.started || !this.capabilitiesValue) {
      throw new RustWorkerError("Rust worker has not completed its startup handshake", "worker_not_ready");
    }
    if (!this.capabilitiesValue.operations.includes(operation)) {
      throw new RustWorkerError(`Rust worker does not advertise operation: ${operation}`, "unsupported_operation");
    }
    if (operation === "cancel") {
      const target = fields.target_id;
      if (typeof target !== "string" || !target.trim()) {
        throw new TypeError("cancel requires a non-empty target_id");
      }
    }
    return this.send({ ...fields, op: operation }, timeoutMs);
  }

  /**
   * Starts a streaming generation. Token events are delivered as they arrive;
   * completion resolves only on done/error/cancelled. The returned ID is the
   * target required by cancelGeneration().
   */
  generate(
    fields: Record<string, unknown>,
    onToken: (event: Extract<RustWorkerResponse, { type: "token" }>) => void,
    timeoutMs = this.requestTimeoutMs,
  ): { requestId: string; completion: Promise<RustWorkerResponse> } {
    if (!this.started || !this.capabilitiesValue) {
      throw new RustWorkerError("Rust worker has not completed its startup handshake", "worker_not_ready");
    }
    if (!this.capabilitiesValue.operations.includes("generate")) {
      throw new RustWorkerError("Rust worker does not advertise generation", "unsupported_operation");
    }
    const requestId = this.nextRequestId();
    const completion = this.send({ ...fields, op: "generate" }, timeoutMs, false, onToken, requestId);
    return { requestId, completion };
  }

  cancelGeneration(requestId: string, timeoutMs = this.requestTimeoutMs): Promise<RustWorkerResponse> {
    return this.request("cancel", { target_id: requestId }, timeoutMs);
  }

  private nextRequestId(): string {
    return `node-${++this.sequence}-${randomUUID()}`;
  }

  stop(): void {
    if (this.stopping) return;
    this.stopping = true;
    this.started = false;
    this.child?.stdin.end();
    if (this.child && this.child.exitCode === null) this.child.kill("SIGTERM");
    this.failAll(new RustWorkerError("Rust worker client stopped", "worker_stopped"));
  }

  private send(
    request: { op: RustWorkerOperation; [key: string]: unknown },
    timeoutMs: number,
    duringStartup = false,
    onEvent?: (event: Extract<RustWorkerResponse, { type: "token" }>) => void,
    requestId?: string,
  ): Promise<RustWorkerResponse> {
    const child = this.child;
    if (!child || child.exitCode !== null || child.stdin.destroyed) {
      return Promise.reject(new RustWorkerError("Rust worker process is not available", "worker_unavailable"));
    }
    if (!duringStartup && this.pending.size >= this.maxInflight) {
      return Promise.reject(new RustWorkerError("Rust worker inflight request limit reached", "worker_busy"));
    }
    const timeout = boundedInteger(timeoutMs, this.requestTimeoutMs, MAX_TIMEOUT_MS);
    const id = requestId ?? this.nextRequestId();
    const frame = encodeRustWorkerFrame({ ...request, v: 1, id } as RustWorkerRequest);

    return new Promise<RustWorkerResponse>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        this.started = false;
        this.stopping = true;
        reject(new RustWorkerError(`Rust worker request timed out after ${timeout}ms`, "worker_timeout"));
        // The serial worker state is uncertain after a timeout; poison and terminate it.
        this.child?.kill("SIGKILL");
      }, timeout);
      this.pending.set(id, { resolve, reject, timer, onEvent });
      child.stdin.write(frame, (error) => {
        if (!error) return;
        const pending = this.pending.get(id);
        if (!pending) return;
        clearTimeout(pending.timer);
        this.pending.delete(id);
        pending.reject(new RustWorkerError(`Failed to write Rust worker request: ${error.message}`, "worker_write_failed"));
      });
    });
  }

  private onStdout(chunk: Buffer): void {
    try {
      for (const response of this.decoder.push(chunk)) {
        if (response.id === null) {
          throw new RustWorkerError("Rust worker emitted an uncorrelated protocol error", "worker_protocol_error");
        }
        const pending = this.pending.get(response.id);
        if (!pending) {
          throw new RustWorkerError(`Rust worker returned an unknown response id: ${response.id}`, "worker_protocol_error");
        }
        if (response.type === "token") {
          pending.onEvent?.(response);
          continue;
        }
        clearTimeout(pending.timer);
        this.pending.delete(response.id);
        pending.resolve(response);
      }
    } catch (error) {
      this.started = false;
      this.stopping = true;
      this.failAll(error instanceof Error ? error : new Error(String(error)));
      this.child?.kill("SIGKILL");
    }
  }

  private onStderr(chunk: Buffer): void {
    const tail = chunk.subarray(Math.max(0, chunk.length - this.maxStderrBytes));
    this.stderrChunks.push(tail);
    this.stderrBytes += tail.length;
    while (this.stderrBytes > this.maxStderrBytes && this.stderrChunks.length) {
      const excess = this.stderrBytes - this.maxStderrBytes;
      const first = this.stderrChunks[0]!;
      if (first.length <= excess) {
        this.stderrChunks.shift();
        this.stderrBytes -= first.length;
      } else {
        this.stderrChunks[0] = first.subarray(excess);
        this.stderrBytes -= excess;
      }
    }
  }

  private failAll(error: Error): void {
    for (const [id, pending] of this.pending) {
      clearTimeout(pending.timer);
      pending.reject(error);
      this.pending.delete(id);
    }
  }
}
