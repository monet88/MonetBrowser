import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { scanContent, scanPath, scanRepo } from "./check-brand.mjs";

const FORBIDDEN_SAMPLES = [
  ["proxyshard", "Uses ProxyShard API"],
  ["shardbrowser", "Welcome to ShardBrowser"],
  ["shardx", "Engine: ShardX"],
  ["shard helper", "Open Shard Helper panel"],
  ["pub-e57a7c60f6934eb09a6600bf2fc59cdc.r2.dev", "https://pub-e57a7c60f6934eb09a6600bf2fc59cdc.r2.dev/file.zip"],
  ["G-PLHRZ45072", "const id = 'g-plhrz45072';"],
  ["shardbrowser.com", "https://shardbrowser.com/download"],
  ["docs.shardx.com", "https://docs.shardx.com/api"],
];

test("detects every forbidden legacy token case-insensitively in un-allowlisted files", () => {
  for (const [token, line] of FORBIDDEN_SAMPLES) {
    const hits = scanContent("src/app/App.tsx", `line 1\n${line}\nline 3`);
    assert.equal(hits.length, 1, `expected 1 hit for ${token}`);
    assert.equal(hits[0].file, "src/app/App.tsx");
    assert.equal(hits[0].line, 2);
    assert.equal(hits[0].token.toLowerCase(), token.toLowerCase());
  }
});

test("detects forbidden tokens in un-allowlisted file paths", () => {
  assert.equal(scanPath("docs/screenshots/shardx-logo.png").length, 1);
  assert.equal(scanPath("docs/screenshots/02-proxyshard-checker.jpg").length, 1);
  assert.equal(scanPath("src/shared/icons/MonetLogo.tsx").length, 0);
});

test("allows clean MonetBrowser content", () => {
  const clean = [
    "# MonetBrowser",
    "Engine: Chromix",
    "Panel: Monet Helper",
    "Monitor: MonetBrowser Fleet",
    "Repo: https://github.com/monet88/MonetBrowser",
  ].join("\n");
  assert.deepEqual(scanContent("README.md", clean), []);
});

test("honors narrow MIT copyright allowlist in LICENSE and ui-kit/LICENSE while catching other legacy lines", () => {
  const validRootLicense = [
    "MIT License",
    "",
    "Copyright (c) 2026 Monet",
    "Copyright (c) 2026 ShardBrowser",
  ].join("\n");
  assert.deepEqual(scanContent("LICENSE", validRootLicense), []);

  const invalidRootLicense = `${validRootLicense}\nVisit https://shardbrowser.com for details.\n`;
  const rootHits = scanContent("LICENSE", invalidRootLicense);
  assert.equal(rootHits.length, 1);
  assert.equal(rootHits[0].line, 5);

  const validKitLicense = [
    "MIT License",
    "",
    "Copyright (c) 2026 Monet",
    "Copyright (c) 2026 ShardBrowser contributors",
  ].join("\n");
  assert.deepEqual(scanContent("ui-kit/LICENSE", validKitLicense), []);

  const invalidKitLicense = `${validKitLicense}\nPowered by ProxyShard\n`;
  const kitHits = scanContent("ui-kit/LICENSE", invalidKitLicense);
  assert.equal(kitHits.length, 1);
  assert.equal(kitHits[0].line, 5);
});

test("honors historical archive doc allowlist while rejecting other docs", () => {
  const legacyText = "Migrated from ShardBrowser / ShardX and ProxyShard R2.";
  assert.deepEqual(scanPath("docs/adr/0002-rebrand-monetbrowser-and-drop-shardx.md"), []);
  assert.deepEqual(scanContent("docs/adr/0001-use-chromix-as-the-managed-engine.md", legacyText), []);
  assert.deepEqual(scanContent("docs/adr/0002-rebrand-monetbrowser-and-drop-shardx.md", legacyText), []);
  assert.deepEqual(scanContent("docs/qualification/chromix-157.0.8103.78.md", legacyText), []);
  assert.deepEqual(scanContent("docs/superpowers/specs/2026-12-03-chromix-engine-design.md", legacyText), []);

  assert.equal(scanContent("docs/adr/0003-future.md", legacyText).length, 1);
  assert.equal(scanContent("docs/agents/domain.md", legacyText).length, 1);
});

test("scanRepo scans tracked UTF-8 and UTF-16 BOM files while skipping raw binary files", () => {
  const repo = mkdtempSync(join(tmpdir(), "monet-brand-repo-"));
  try {
    execFileSync("git", ["init"], { cwd: repo, stdio: "ignore" });
    writeFileSync(join(repo, "clean.txt"), "MonetBrowser\n");
    writeFileSync(join(repo, "bad.txt"), "ShardBrowser\n");
    writeFileSync(join(repo, "raw.bin"), Buffer.from([0x00, 0x01, 0x02, ...Buffer.from("ShardX")]));
    writeFileSync(join(repo, "utf16.txt"), Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from("Legacy ShardX\n", "utf16le")]));
    execFileSync("git", ["add", "clean.txt", "bad.txt", "raw.bin", "utf16.txt"], { cwd: repo, stdio: "ignore" });
    const { scanned, violations } = scanRepo(repo);
    assert.equal(scanned, 4);
    assert.deepEqual(
      violations.map((v) => v.file).sort(),
      ["bad.txt", "utf16.txt"],
    );
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
});
