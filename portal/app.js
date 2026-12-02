import { sha256File } from "./sha256.js";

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
  uploadButton.disabled = !selectedFile;
}
function apiBase() {
  const value = apiInput.value.trim();
  if (!value) throw new Error("Enter the Neon migration API URL.");
  const url = new URL(value);
  if (url.protocol !== "https:" || url.port || url.username || url.password || url.search || url.hash) {
    throw new Error("Use the HTTPS Neon Function invocation URL without credentials, a port, query, or fragment.");
  }
  if (!/^[a-z0-9-]+\.compute\.[a-z0-9-]+\.(?:us-east-2|us-east-1|eu-central-1|ap-southeast-1)\.aws\.neon\.tech$/i.test(url.hostname) || (url.pathname !== "/" && url.pathname !== "")) {
    throw new Error("The migration API must be a Neon Function invocation URL.");
  }
  return url.toString().replace(/\/$/, "");
}
function authHeaders(extra = {}) {
  const secret = secretInput.value;
  if (!secret || secret.length < 32) throw new Error("Enter the private migration key.");
  return { Authorization: `Bearer ${secret}`, ...extra };
}
function requestJson(url, options) {
  return fetch(url, options).then(async (response) => {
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
  uploadButton.disabled = true;
  progress.classList.remove("hidden");
  bar.style.width = "0%";
  try {
    if (!selectedFile) throw new Error("Choose a database export first.");
    const isJson = selectedFile.name.toLowerCase().endsWith(".json");
    if (selectedFile.size < (isJson ? 2 : 4096)) throw new Error("The selected file is too small to be a valid database export.");
    if (isJson && selectedFile.size > 8 * 1024 ** 2) throw new Error("JSON imports are limited to 8 MiB on the Render Free memory profile. Use a SQLite export for larger databases.");
    if (selectedFile.size > 4 * 1024 ** 3) throw new Error("Maximum supported SQLite upload size is 4 GiB.");
    const base = apiBase();
    setStatus("Calculating SHA-256 without buffering the full file…");
    const checksum = await sha256File(selectedFile);
    setStatus("Creating a private upload authorization…");
    const created = await requestJson(base + "/v1/migrations", {
      method: "POST",
      headers: authHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify({ filename: selectedFile.name, byteLength: selectedFile.size, sha256: checksum }),
    });
    setStatus("Uploading directly to private Neon Object Storage…");
    await uploadObject(created.upload.url, created.upload.headers, selectedFile);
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
