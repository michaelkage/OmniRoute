import { sha256File } from "./sha256.js";
import { normalizeNeonFunctionUrl } from "./neon-url.js";

const $ = (id) => document.getElementById(id);
const apiInput = $("api");
const secretInput = $("secret");
const fileInput = $("file");
const drop = $("drop");
const uploadButton = $("upload");
const statusNode = $("status");
const progress = $("progress");
const bar = $("bar");
const fileInfo = $("fileInfo");
let selectedFile = null;
let uploading = false;

function setStatus(message, type = "") {
  statusNode.textContent = message;
  statusNode.className = "status" + (type ? " " + type : "");
}
function setFile(file) {
  selectedFile = file || null;
  fileInfo.classList.toggle("hidden", !selectedFile);
  fileInfo.textContent = selectedFile
    ? `${selectedFile.name} · ${(selectedFile.size / 1024 / 1024).toFixed(2)} MiB`
    : "";
  uploadButton.disabled = uploading || !selectedFile;
}
function apiBase() {
  return normalizeNeonFunctionUrl(apiInput.value);
}
function authHeaders(extra = {}) {
  const secret = secretInput.value;
  if (!/^[a-f0-9]{64}$/i.test(secret)) throw new Error("Enter the 64-character hexadecimal key generated with openssl rand -hex 32.");
  return { Authorization: `Bearer ${secret}`, ...extra };
}
function requestJson(url, options) {
  return fetch(url, { ...options, signal: options.signal ?? AbortSignal.timeout(30_000) }).then(async (response) => {
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.error || `Migration API returned HTTP ${response.status}`);
    return body;
  });
}
function uploadObject(url, headers, file) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("PUT", url);
    for (const [key, value] of Object.entries(headers)) xhr.setRequestHeader(key, value);
    xhr.upload.onprogress = (event) => {
      if (event.lengthComputable) bar.style.width = `${Math.round(event.loaded / event.total * 100)}%`;
    };
    xhr.onload = () => xhr.status >= 200 && xhr.status < 300
      ? resolve()
      : reject(new Error(`Object storage rejected the upload (HTTP ${xhr.status}). Check the bucket CORS policy and signed headers.`));
    xhr.onerror = () => reject(new Error("Network error while uploading to object storage."));
    xhr.onabort = () => reject(new Error("Upload cancelled."));
    xhr.send(file);
  });
}
async function startUpload() {
  if (uploading) return;
  const file = selectedFile;
  if (!file) return;
  uploading = true;
  uploadButton.disabled = true;
  progress.classList.remove("hidden");
  bar.style.width = "0%";
  try {
    const isJson = file.name.toLowerCase().endsWith(".json");
    if (file.size < (isJson ? 2 : 4096)) throw new Error("The selected file is too small to be a valid database export.");
    if (isJson && file.size > 8 * 1024 ** 2) throw new Error("JSON imports are limited to 8 MiB on the Render Free memory profile. Use a SQLite export for larger databases.");
    if (file.size > 128 * 1024 ** 2) throw new Error("SQLite uploads are limited to 128 MiB on the Render Free profile.");
    const base = apiBase();
    setStatus("Calculating SHA-256 without buffering the full file…");
    const checksum = await sha256File(file);
    setStatus("Creating a private upload authorization…");
    const created = await requestJson(base + "/v1/migrations", {
      method: "POST",
      headers: authHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify({ filename: file.name, byteLength: file.size, sha256: checksum }),
    });
    setStatus("Uploading directly to private Neon Object Storage…");
    await uploadObject(created.upload.url, created.upload.headers, file);
    setStatus("Verifying the uploaded object…");
    const finalized = await requestJson(base + `/v1/migrations/${created.id}/finalize`, {
      method: "POST",
      headers: authHeaders(),
    });
    if (finalized.state !== "ready") throw new Error("The migration was uploaded but is not ready to restore.");
    setStatus(`Upload verified. Migration ID: ${created.id}. Configure Render with this migration ID to restore it.`, "success");
    bar.style.width = "100%";
  } catch (error) {
    setStatus(error instanceof Error ? error.message : "Upload failed.", "error");
  } finally {
    uploading = false;
    uploadButton.disabled = !selectedFile;
  }
}
drop.addEventListener("click", () => fileInput.click());
fileInput.addEventListener("click", (event) => event.stopPropagation());
drop.addEventListener("keydown", (event) => {
  if (event.key === "Enter" || event.key === " ") { event.preventDefault(); fileInput.click(); }
});
fileInput.addEventListener("change", () => setFile(fileInput.files?.[0]));
for (const eventName of ["dragenter", "dragover"]) drop.addEventListener(eventName, (event) => {
  event.preventDefault(); drop.classList.add("drag");
});
for (const eventName of ["dragleave", "drop"]) drop.addEventListener(eventName, (event) => {
  event.preventDefault(); drop.classList.remove("drag");
});
drop.addEventListener("drop", (event) => setFile(event.dataTransfer?.files?.[0]));
uploadButton.addEventListener("click", startUpload);
