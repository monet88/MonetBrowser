import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));

test("SEC-05 outbound network check allows only loopback hosts", () => {
  const src = readFileSync(join(ROOT, "e2e/security.spec.ts"), "utf8");
  const match = src.match(/test\("SEC-05:[\s\S]*?\n\}\);/);
  assert.ok(match, "SEC-05 test must exist in e2e/security.spec.ts");
  assert.ok(
    match[0].includes("!/^https?:\\/\\/(127\\.0\\.0\\.1|localhost)(:|\\/|$)/.test(url)"),
    "SEC-05 must allow only 127.0.0.1 and localhost in outbound URL filter",
  );
});
