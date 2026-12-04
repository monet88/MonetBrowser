// Cross-platform env wrapper: `node scripts/run-env.mjs KEY=VAL [...] -- <command> [args...]`
import { spawnSync } from "node:child_process";

const args = process.argv.slice(2);
const sep = args.indexOf("--");
if (sep === -1 || sep === args.length - 1) {
  console.error("Usage: node scripts/run-env.mjs KEY=VAL [...] -- <command> [args...]");
  process.exit(2);
}

const env = { ...process.env };
for (const pair of args.slice(0, sep)) {
  const eq = pair.indexOf("=");
  if (eq <= 0) {
    console.error(`Invalid env assignment: ${pair}`);
    process.exit(2);
  }
  env[pair.slice(0, eq)] = pair.slice(eq + 1);
}

const cmdArgs = args.slice(sep + 1);
const res = process.platform === "win32"
  // Single command string avoids Node 22 DEP0190 while resolving .cmd shims.
  ? spawnSync(cmdArgs.map((a) => (/[\s"&|<>^()]/.test(a) ? `"${a.replace(/"/g, '\\"')}"` : a)).join(" "), {
      stdio: "inherit",
      env,
      shell: true,
    })
  : spawnSync(cmdArgs[0], cmdArgs.slice(1), { stdio: "inherit", env });

if (res.error) {
  console.error(res.error);
  process.exit(1);
}
process.exit(res.status ?? 1);
