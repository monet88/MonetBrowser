import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const SCRIPT = join(ROOT, "scripts/run-env.mjs");

test("run-env sets multiple env vars, forwards args, and propagates exit codes", () => {
  const ok = spawnSync(
    process.execPath,
    [SCRIPT, "FOO=hello", "BAR=world", "--", process.execPath, "-e", "process.stdout.write(process.env.FOO + ':' + process.env.BAR + ':' + process.argv[1])", "arg with spaces"],
    { encoding: "utf8" },
  );
  assert.equal(ok.status, 0);
  assert.equal(ok.stdout, "hello:world:arg with spaces");

  const meta = spawnSync(
    process.execPath,
    [SCRIPT, "FOO=1", "--", process.execPath, "-e", "process.stdout.write(process.argv[1])", "a|b"],
    { encoding: "utf8" },
  );
  assert.equal(meta.status, 0);
  assert.equal(meta.stdout, "a|b");

  const fail = spawnSync(
    process.execPath,
    [SCRIPT, "FOO=1", "--", process.execPath, "-e", "process.exit(3)"],
    { encoding: "utf8" },
  );
  assert.equal(fail.status, 3);
});
