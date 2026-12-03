import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import ts from "typescript";

test("Neon infrastructure config parses and declares private migration storage and scheduled cleanup", () => {
  const filename = new URL("../../neon-migration/neon.ts", import.meta.url);
  const sourceText = fs.readFileSync(filename, "utf8");
  const source = ts.createSourceFile(filename.pathname, sourceText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  assert.deepEqual(source.parseDiagnostics, []);
  assert.match(sourceText, /buckets:\s*\{\s*["']omniroute-migrations["']:\s*\{\s*access:\s*"private"\s*\},?\s*\}/s);
  assert.match(sourceText, /OMNIROUTE_MIGRATION_BUCKET:[\s\S]*?"omniroute-migrations"/);
  assert.match(sourceText, /hourly-migration-cleanup/);
  assert.match(sourceText, /functionPath:\s*"\/internal\/cleanup"/);
});
