// Fails when any tracked file path or text content carries forbidden legacy
// brand tokens outside the narrow MIT copyright and historical archive allowlist.
// Run it with `npm run check:brand`.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));

const FORBIDDEN_TOKENS = [
  "proxyshard",
  "shardbrowser",
  "shardx",
  "shard helper",
  "pub-e57a7c60f6934eb09a6600bf2fc59cdc.r2.dev",
  "G-PLHRZ45072",
  "shardbrowser.com",
  "docs.shardx.com",
];

const escapeRegex = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const FORBIDDEN_RE = new RegExp(
  [...FORBIDDEN_TOKENS].sort((a, b) => b.length - a.length).map(escapeRegex).join("|"),
  "i",
);

const BINARY_EXT_RE = /\.(png|jpe?g|webp|gif|ico|icns|woff2?|ttf|otf|pdf|wasm|exe|dll|so|dylib|zip|gz|tar)$/i;

const ALLOWLISTED_ARCHIVE_FILES = new Set([
  "docs/adr/0001-use-chromix-as-the-managed-engine.md",
  "docs/adr/0002-rebrand-monetbrowser-and-drop-shardx.md",
  "docs/qualification/chromix-157.0.8103.78.md",
  "docs/superpowers/specs/2026-12-03-chromix-engine-design.md",
  "scripts/check-brand.mjs",
  "scripts/check-brand.test.mjs",
]);

const ALLOWLISTED_LICENSE_LINES = {
  "LICENSE": new Set(["Copyright (c) 2026 ShardBrowser"]),
  "ui-kit/LICENSE": new Set(["Copyright (c) 2026 ShardBrowser contributors"]),
};

const normPath = (relPath) => relPath.replace(/\\/g, "/");

export function isAllowlistedFile(relPath) {
  return ALLOWLISTED_ARCHIVE_FILES.has(normPath(relPath));
}

export function scanPath(relPath) {
  const file = normPath(relPath);
  if (isAllowlistedFile(file)) return [];
  const match = FORBIDDEN_RE.exec(file);
  return match ? [{ file, line: 0, token: match[0], text: file }] : [];
}

export function scanContent(relPath, text) {
  const file = normPath(relPath);
  if (isAllowlistedFile(file)) return [];
  const licenseAllow = ALLOWLISTED_LICENSE_LINES[file];
  const violations = [];
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (licenseAllow && licenseAllow.has(line.trim())) continue;
    const match = FORBIDDEN_RE.exec(line);
    if (match) {
      violations.push({ file, line: i + 1, token: match[0], text: line.trim() });
    }
  }
  return violations;
}

export function decodeText(buf) {
  if (buf.length >= 2 && buf[0] === 0xff && buf[1] === 0xfe) {
    return buf.subarray(2).toString("utf16le");
  }
  if (buf.length >= 2 && buf[0] === 0xfe && buf[1] === 0xff) {
    const swapped = Buffer.from(buf.subarray(2));
    for (let i = 0; i + 1 < swapped.length; i += 2) {
      [swapped[i], swapped[i + 1]] = [swapped[i + 1], swapped[i]];
    }
    return swapped.toString("utf16le");
  }
  return buf.includes(0) ? null : buf.toString("utf8");
}

export function scanRepo(root = ROOT) {
  const tracked = execFileSync("git", ["ls-files", "-z"], { cwd: root, encoding: "utf8" })
    .split("\0")
    .filter(Boolean);
  const violations = [];
  let scanned = 0;
  for (const relPath of tracked) {
    const full = join(root, relPath);
    if (!existsSync(full)) continue;
    scanned += 1;
    violations.push(...scanPath(relPath));
    if (BINARY_EXT_RE.test(relPath) || isAllowlistedFile(relPath)) continue;
    const text = decodeText(readFileSync(full));
    if (text === null) continue;
    violations.push(...scanContent(relPath, text));
  }
  return { scanned, violations };
}

function isMain() {
  try {
    return import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href;
  } catch {
    return false;
  }
}

if (process.argv[1] && isMain()) {
  const { scanned, violations } = scanRepo(ROOT);
  if (violations.length > 0) {
    for (const v of violations) {
      const loc = v.line > 0 ? `${v.file}:${v.line}` : `${v.file} (path)`;
      console.log(`${loc}: forbidden brand token "${v.token}" — ${v.text.slice(0, 120)}`);
    }
    console.log(`\n${violations.length} brand violation(s) across ${scanned} tracked files`);
    process.exit(1);
  }
  console.log(`brand OK: ${scanned} tracked files clean`);
}
