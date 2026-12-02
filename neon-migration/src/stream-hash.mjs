import { createHash } from "node:crypto";

export async function hashReadableBody(body) {
  if (!body || typeof body[Symbol.asyncIterator] !== "function") {
    throw new TypeError("Object storage response body is not an async iterable stream.");
  }
  const hash = createHash("sha256");
  let byteLength = 0;
  for await (const chunk of body) {
    const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    byteLength += bytes.byteLength;
    hash.update(bytes);
  }
  return { byteLength, sha256: hash.digest("hex") };
}
