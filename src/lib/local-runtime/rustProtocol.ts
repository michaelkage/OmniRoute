import { StringDecoder } from "node:string_decoder";

export const RUST_WORKER_PROTOCOL_VERSION = 1 as const;
export const RUST_WORKER_MAX_FRAME_BYTES = 1024 * 1024;

export type RustWorkerRequest =
  | { v: 1; id: string; op: "ping" }
  | { v: 1; id: string; op: "capabilities" }
  | { v: 1; id: string; op: "cancel"; target_id: string }
  | { v: 1; id: string; op: "generate"; [key: string]: unknown };

type RustWorkerResponseBase = { v: 1; id: string | null };
export type RustWorkerResponse =
  | (RustWorkerResponseBase & {
      type: "result";
      ok: true;
      result: Record<string, unknown>;
      error?: never;
      token_id?: never;
      text?: never;
    })
  | (RustWorkerResponseBase & {
      type: "error" | "cancelled";
      ok: false;
      error: { code: string; message: string };
      result?: never;
      token_id?: never;
      text?: never;
    })
  | (RustWorkerResponseBase & {
      type: "token";
      ok: true;
      token_id: number;
      text: string;
      result?: never;
      error?: never;
    })
  | (RustWorkerResponseBase & {
      type: "done";
      ok: true;
      result?: never;
      error?: never;
      token_id?: never;
      text?: never;
    });

export function encodeRustWorkerFrame(request: RustWorkerRequest): Buffer {
  if (request.v !== RUST_WORKER_PROTOCOL_VERSION || !request.id.trim()) {
    throw new TypeError("Rust worker requests require protocol v1 and a non-empty id");
  }
  const frame = Buffer.from(JSON.stringify(request) + "\n", "utf8");
  if (frame.byteLength > RUST_WORKER_MAX_FRAME_BYTES) {
    throw new RangeError("Rust worker frame exceeds 1 MiB");
  }
  return frame;
}

export function decodeRustWorkerResponse(line: string): RustWorkerResponse {
  if (Buffer.byteLength(line, "utf8") > RUST_WORKER_MAX_FRAME_BYTES) {
    throw new RangeError("Rust worker response exceeds 1 MiB");
  }
  const value: unknown = JSON.parse(line);
  if (value === null || typeof value !== "object") {
    throw new TypeError("Rust worker response must be an object");
  }
  const response = value as Record<string, unknown>;
  if (
    response.v !== RUST_WORKER_PROTOCOL_VERSION ||
    !(response.id === null || (typeof response.id === "string" && response.id.length > 0)) ||
    typeof response.type !== "string" ||
    typeof response.ok !== "boolean"
  ) {
    throw new TypeError("Rust worker response envelope is invalid");
  }

  if (response.type === "result") {
    if (response.ok !== true || response.result === null ||
        typeof response.result !== "object" || Array.isArray(response.result) ||
        response.error !== undefined) {
      throw new TypeError("Rust worker result frame is invalid");
    }
    return response as RustWorkerResponse;
  }
  if (response.type === "token") {
    if (response.ok !== true || !Number.isSafeInteger(response.token_id) ||
        (response.token_id as number) < 0 || typeof response.text !== "string" ||
        response.result !== undefined || response.error !== undefined) {
      throw new TypeError("Rust worker token frame is invalid");
    }
    return response as RustWorkerResponse;
  }
  if (response.type === "done") {
    if (response.ok !== true || response.result !== undefined || response.error !== undefined) {
      throw new TypeError("Rust worker completion frame is invalid");
    }
    return response as RustWorkerResponse;
  }
  if (response.type === "error" || response.type === "cancelled") {
    const error = response.error as Record<string, unknown> | undefined;
    if (response.ok !== false || error === null || typeof error !== "object" ||
        typeof error.code !== "string" || !error.code ||
        typeof error.message !== "string" || !error.message ||
        response.result !== undefined) {
      throw new TypeError("Rust worker error frame is invalid");
    }
    return response as RustWorkerResponse;
  }
  throw new TypeError("Rust worker response type is unsupported");
}

/** Incremental UTF-8/JSONL decoder with a strict per-frame byte ceiling. */
export class RustWorkerFrameDecoder {
  private readonly utf8 = new StringDecoder("utf8");
  private buffered = "";

  push(chunk: Buffer): RustWorkerResponse[] {
    this.buffered += this.utf8.write(chunk);
    const frames: RustWorkerResponse[] = [];
    for (;;) {
      const newline = this.buffered.indexOf("\n");
      if (newline < 0) break;
      const line = this.buffered.slice(0, newline);
      this.buffered = this.buffered.slice(newline + 1);
      if (Buffer.byteLength(line, "utf8") > RUST_WORKER_MAX_FRAME_BYTES) {
        throw new RangeError("Rust worker response exceeds 1 MiB");
      }
      if (line.trim()) frames.push(decodeRustWorkerResponse(line));
    }
    if (Buffer.byteLength(this.buffered, "utf8") > RUST_WORKER_MAX_FRAME_BYTES) {
      throw new RangeError("Rust worker emitted an unterminated oversized frame");
    }
    return frames;
  }

  finish(): void {
    this.buffered += this.utf8.end();
    if (this.buffered.length > 0) {
      throw new Error("Rust worker closed with an unterminated JSONL frame");
    }
  }
}
