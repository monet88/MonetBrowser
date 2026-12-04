import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const ENTRY = path.join(DIR, "index.js");
const PKG_PATH = path.join(DIR, "package.json");
const LEGACY_TOKEN = ["shard", "x"].join("");
const LEGACY_ENV_PREFIX = LEGACY_TOKEN.toUpperCase() + "_";

async function startStubApi({ requireToken } = {}) {
  const requests = [];
  const server = http.createServer((req, res) => {
    requests.push({
      method: req.method,
      url: req.url,
      auth: req.headers.authorization ?? null,
    });
    if (req.url === "/health") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ ok: true, name: "monetbrowser" }));
      return;
    }
    if (req.url === "/profiles") {
      if (requireToken && req.headers.authorization !== `Bearer ${requireToken}`) {
        res.writeHead(401, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: "unauthorized" }));
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify([{ id: "p1", name: "Test" }]));
      return;
    }
    res.writeHead(404, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ error: "not found" }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return {
    url: `http://127.0.0.1:${port}`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

async function getClosedPortUrl() {
  const server = http.createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return `http://127.0.0.1:${port}`;
}

async function withMcpClient(envOverrides, fn) {
  const env = { ...process.env };
  delete env.MONET_API;
  delete env.MONET_TOKEN;
  delete env[`${LEGACY_ENV_PREFIX}API`];
  delete env[`${LEGACY_ENV_PREFIX}TOKEN`];
  delete env.MCP_HTTP_PORT;
  for (const [k, v] of Object.entries(envOverrides)) {
    if (v === undefined) delete env[k];
    else env[k] = v;
  }
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [ENTRY],
    cwd: DIR,
    env,
    stderr: "pipe",
  });
  const client = new Client({ name: "mcp-contract-test", version: "1.0.0" });
  await client.connect(transport);
  try {
    return await fn(client);
  } finally {
    await client.close().catch(() => {});
  }
}

test("package metadata and syntax check", () => {
  const pkg = JSON.parse(fs.readFileSync(PKG_PATH, "utf8"));
  assert.equal(pkg.name, "monetbrowser-mcp");
  assert.equal(pkg.version, "1.0.0");
  assert.deepEqual(pkg.bin, { "monetbrowser-mcp": "index.js" });
  execFileSync(process.execPath, ["--check", ENTRY], { cwd: DIR });
});

test("MCP files contain no legacy brand tokens", () => {
  const forbidden = [
    new RegExp(LEGACY_TOKEN, "i"),
    new RegExp(["shard", "browser"].join(""), "i"),
    new RegExp(["proxy", "shard"].join(""), "i"),
  ];
  for (const file of ["package.json", "index.js", "README.md"]) {
    const content = fs.readFileSync(path.join(DIR, file), "utf8");
    for (const re of forbidden) {
      assert.equal(re.test(content), false, `${file} matched forbidden pattern ${re}`);
    }
  }
});

test("MCP server identifies as monet v1.0.0 and uses MONET_API / MONET_TOKEN", async () => {
  const stub = await startStubApi({ requireToken: "monet-secret" });
  try {
    await withMcpClient(
      { MONET_API: stub.url, MONET_TOKEN: "monet-secret" },
      async (client) => {
        assert.deepEqual(client.getServerVersion(), { name: "monet", version: "1.0.0" });
        const res = await client.callTool({ name: "health_check", arguments: {} });
        const payload = JSON.parse(res.content[0].text);
        assert.deepEqual(payload, {
          ok: true,
          api: stub.url,
          tokenAccepted: true,
          profiles: 1,
        });
      },
    );
    assert.equal(stub.requests[0].url, "/health");
    assert.equal(stub.requests[1].url, "/profiles");
    assert.equal(stub.requests[1].auth, "Bearer monet-secret");
  } finally {
    await stub.close();
  }
});

test("MCP server ignores legacy env vars and defaults to http://127.0.0.1:40325", async () => {
  const stub = await startStubApi({ requireToken: "monet-secret" });
  const closedUrl = await getClosedPortUrl();
  try {
    await withMcpClient(
      {
        [`${LEGACY_ENV_PREFIX}API`]: stub.url,
        [`${LEGACY_ENV_PREFIX}TOKEN`]: "monet-secret",
      },
      async (client) => {
        const res = await client.callTool({ name: "health_check", arguments: {} });
        const payload = JSON.parse(res.content[0].text);
        assert.equal(payload.api, "http://127.0.0.1:40325");
      },
    );
    assert.equal(stub.requests.length, 0, "legacy API env var must not be consulted");

    await withMcpClient(
      {
        MONET_API: stub.url,
        [`${LEGACY_ENV_PREFIX}TOKEN`]: "monet-secret",
      },
      async (client) => {
        const res = await client.callTool({ name: "health_check", arguments: {} });
        const payload = JSON.parse(res.content[0].text);
        assert.equal(payload.ok, false);
        assert.equal(payload.tokenAccepted, false);
        assert.match(payload.reason, /MONET_TOKEN/);
        assert.doesNotMatch(payload.reason, new RegExp(LEGACY_TOKEN, "i"));
      },
    );
    assert.equal(stub.requests[1].auth, null, "legacy token env var must not be sent");

    await withMcpClient({ MONET_API: closedUrl }, async (client) => {
      const res = await client.callTool({ name: "health_check", arguments: {} });
      const payload = JSON.parse(res.content[0].text);
      assert.equal(payload.ok, false);
      assert.match(payload.reason, /MONET_API/);
      assert.doesNotMatch(payload.reason, new RegExp(LEGACY_TOKEN, "i"));
    });
  } finally {
    await stub.close();
  }
});
