import fs from "node:fs/promises";

const source = await fs.readFile("Dockerfile", "utf8");
const boundary = source.indexOf("FROM runner-base AS runner-cli-core");
if (boundary < 0) throw new Error("Dockerfile is missing the runner-cli-core stage boundary.");
const expected = source.slice(0, boundary).trimEnd() +
  "\n\n# Render's web service uses the web runtime only; omit CLI tooling and Docker client layers.\nFROM runner-web AS render-web\n";
const target = "Dockerfile.render";
if (process.argv.includes("--write")) {
  await fs.writeFile(target, expected);
  process.stdout.write(`Generated ${target} from Dockerfile runner-web stage.\n`);
} else {
  const actual = await fs.readFile(target, "utf8");
  if (actual !== expected) {
    process.stderr.write(`${target} is stale. Run node scripts/render/generate-dockerfile.mjs --write\n`);
    process.exitCode = 1;
  } else {
    process.stdout.write(`${target} matches the runner-web stage.\n`);
  }
}
