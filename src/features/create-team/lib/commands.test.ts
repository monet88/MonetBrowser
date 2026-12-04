// node --test: the guide's command lines (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { binaryCommand, dockerCommand } from "./commands.ts";

test("a name goes in as one word in either shell, and a blank one is left to the server", () => {
  assert.match(dockerCommand("Ads crew"), /ghcr\.io\/monet88\/monetbrowser-team-server:latest/);
  assert.match(dockerCommand("Ads crew"), /--name monetbrowser-team\b.*-v monetbrowser-team:\/data/);
  assert.match(dockerCommand("Ads crew"), /-e MONET_TEAM_NAME='Ads crew' -e MONET_TEAM_BIND=0\.0\.0\.0:8787 -e MONET_TEAM_DATA_DIR=\/data/);
  assert.match(dockerCommand("Bob's"), /MONET_TEAM_NAME='Bob'\\''s'/);
  assert.doesNotMatch(dockerCommand("  "), /MONET_TEAM_NAME/);
  assert.match(binaryCommand("Bob's", "windows"), /^\$env:MONET_TEAM_NAME='Bob''s'; \$env:MONET_TEAM_BIND='0\.0\.0\.0:8787';/);
  assert.match(binaryCommand("", "windows"), /\.\\monetbrowser-team-server\.exe$/);
  assert.match(binaryCommand("Ads", "unix"), /^chmod \+x \.\/monetbrowser-team-server && MONET_TEAM_NAME='Ads' MONET_TEAM_BIND=/);
});
