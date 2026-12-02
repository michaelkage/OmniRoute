const ICONS = Object.freeze({
  info: "◆",
  success: "✓",
  warn: "⚠",
  error: "✖",
  progress: "↻",
});

export function formatBytes(value) {
  const bytes = Number(value);
  if (!Number.isFinite(bytes) || bytes < 0) return "unknown";
  if (bytes < 1024) return bytes + " B";
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let size = bytes;
  let index = -1;
  do {
    size /= 1024;
    index += 1;
  } while (size >= 1024 && index < units.length - 1);
  return size.toFixed(size >= 100 ? 0 : size >= 10 ? 1 : 2) + " " + units[index];
}

export function logOps(scope, event, details = {}, level = "info") {
  const timestamp = new Date().toISOString();
  const icon = ICONS[level] || ICONS.info;
  const suffix = Object.keys(details).length ? " " + JSON.stringify(details) : "";
  const line = timestamp + " " + icon + " [" + scope + "] " + event + suffix;
  const output = level === "error" ? console.error : level === "warn" ? console.warn : console.log;
  output(line);
}
