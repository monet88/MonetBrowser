<p align="center">
  <img src="src-tauri/icons/icon-source.svg" alt="MonetBrowser" width="96" height="96">
</p>

<h1 align="center">MonetBrowser</h1>

<p align="center">
  <strong>Desktop launcher for managing isolated browser identities, proxies, fingerprints, automation, and self-hosted team sync.</strong><br>
  Powered by the Chromix managed engine with optional local Google Chrome, a Local HTTP API, and an MCP server.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-MIT-blue?style=flat-square"></a>
  <a href="https://github.com/monet88/MonetBrowser/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/monet88/MonetBrowser?style=flat-square&logo=github&label=release&color=blueviolet"></a>
  <a href="https://github.com/monet88/MonetBrowser/commits"><img alt="Last commit" src="https://img.shields.io/github/last-commit/monet88/MonetBrowser?style=flat-square&color=success"></a>
</p>

<p align="center">
  <a href="#overview">Overview</a> |
  <a href="#features">Features</a> |
  <a href="#quick-start">Install</a> |
  <a href="#local-api">Local API</a> |
  <a href="#mcp-server">MCP server</a> |
  <a href="#team-spaces-and-sync-self-hosted">Team & Sync</a>
</p>

---

## Overview

MonetBrowser runs isolated browser **Profiles** side by side. Each Profile owns a full device fingerprint (GPU, WebGL/WebGPU, screen and refresh rate, fonts, audio, timezone, locale, geolocation, WebRTC policy), an optional HTTP/SOCKS5 proxy binding, and a dedicated `user-data-dir` for cookies and site storage.

MonetBrowser provides three control surfaces over the same local state:

* **Desktop UI:** Tauri + React workspace for managing Profiles, Proxies, Fingerprints, Extensions, Bookmarks, Automation projects, and Team/Personal Sync.
* **Local API:** Bearer-JWT authenticated HTTP server on `127.0.0.1:40325` for creating, starting, and stopping Profiles and retrieving CDP WebSocket endpoints.
* **MCP server (`monet`):** connects MonetBrowser to Claude Desktop, Cursor, and other MCP clients through the Local API and CDP (`patchright`).

### Browser engines

* **Chromix (default managed engine):** MonetBrowser downloads and manages Chromix from the runtime manifest (`MONET_MANIFEST_URL`, defaulting to `https://raw.githubusercontent.com/monet88/MonetBrowser/main/runtime.json`, or overridden locally via `MONET_ENGINE`).
* **Google Chrome (optional local engine):** use a locally installed Google Chrome build for unsynced personal Profiles with separate browser data (`user-data-chrome`).

---

## Features

* **Profile workspace:** isolated `user-data-dir` per Profile, persistent sessions, bulk import, Folders, Tags, Saved Views, Pinned Profiles, Profile templates, cloning, and 7-day Trash with selective recovery.
* **Fingerprint editor & library:** deterministic noise controls, per-OS device presets, host-aware CPU/RAM randomization, and manual/JSON fingerprint import. Starter fingerprint archive seeding is optional in the runtime manifest and skipped cleanly when absent.
* **Proxy manager:** SOCKS5 / HTTP / HTTPS, bulk paste-import, live connectivity + UDP relay + IP geolocation checks, and per-Profile proxy assignment with automatic timezone/locale/geolocation resolution.
* **Automation & Fleet monitor:** visual block workflows (navigation, pointer, keyboard, touch, waits, requests, flow control), live recording, multi-profile runs monitored in **MonetBrowser Fleet**, **Monet Helper** quick actions/autofill, and custom WebAssembly automation modules (see [docs/automation-module-example](docs/automation-module-example/README.md)).
* **Extension library & folder bookmarks:** install extensions from Chrome Web Store URLs/IDs or local `.crx`/`.zip`/unpacked folders; link bookmarks to Folders so every Profile in that Folder receives them at launch.
* **Cookie I/O:** import and export Chromium Cookies SQLite databases with platform decryption.
* **Team spaces & personal sync:** end-to-end encrypted synchronization through your own self-hosted `monetbrowser-team-server` (`monet-tls/1`, `monet-wire/1`).

---

## Quick start

### Option A: download a release

Download the build for your OS from [GitHub Releases](https://github.com/monet88/MonetBrowser/releases/latest):

* **macOS** (Apple Silicon): open the `.dmg` and drag **MonetBrowser.app** to Applications.
* **Windows**: install with the `.msi` or run the standalone portable executable `MonetBrowser-portable-win-x64.exe` (uses the system Evergreen WebView2 runtime; if SmartScreen prompts on an unsigned build, choose *More info* -> *Run anyway*).
* **Linux**: run the `.AppImage` (`chmod +x MonetBrowser.AppImage && ./MonetBrowser.AppImage`) or install the `.deb` (`sudo apt install ./MonetBrowser.deb`).

On Linux, Chromium-based engines require standard shared libraries (`unzip`, `libnss3`, `libnspr4`, `libatk1.0-0`, `libatk-bridge2.0-0`, `libcups2`, `libxkbcommon0`, `libxcomposite1`, `libxdamage1`, `libxfixes3`, `libxrandr2`, `libgbm1`, `libpango-1.0-0`, `libcairo2`, `libasound2`, `libxshmfence1`).

### Option B: build from source

```bash
npm install
npm run build:ui-kit
npm run tauri dev      # dev (hot reload)
# or
npm run tauri build    # release bundle in src-tauri/target/release/bundle/
```

### Data & configuration directories

MonetBrowser stores its configuration, Profiles, proxies, extensions, and local runtime data under a dedicated `monetbrowser` directory:

* **macOS:** `~/Library/Application Support/monetbrowser/`
* **Windows:** `%APPDATA%\monetbrowser\` and `%LOCALAPPDATA%\monetbrowser\`
* **Linux:** `~/.config/monetbrowser/` and `~/.local/share/monetbrowser/`

### Runtime environment variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `MONET_MANIFEST_URL` | `https://raw.githubusercontent.com/monet88/MonetBrowser/main/runtime.json` | Override the runtime manifest URL. |
| `MONET_ENGINE` | — | Path to a local Chromix executable or `.app` bundle. |
| `MONET_API` | `http://127.0.0.1:40325` | Base URL used by the MCP server. |
| `MONET_TOKEN` | — | Bearer JWT used by the MCP server. |

---

## Usage

### 1. Desktop UI

Add proxies in *Proxies*, create or import Profiles in *Profiles*, assign a proxy, and select **Start**. Each Profile launches with its isolated `user-data-dir`, resolved proxy locale/timezone/geolocation, and WebRTC/QUIC policy.

<a id="local-api"></a>
### 2. Local API

MonetBrowser runs an embedded `axum` HTTP server bound to `127.0.0.1:40325` (port configurable in *Settings -> Local API*). Every endpoint except `GET /health` requires the Bearer JWT shown in *Settings -> Local API*. Regenerating the token rotates the signing secret immediately.

* **OpenAPI schema:** [openapi.yaml](openapi.yaml)
* **Health check:** `GET /health` returns `{"ok":true,"name":"monetbrowser","version":"1.0.0"}`.

Start a Profile with CDP enabled and stop it:

```bash
TOKEN="<Bearer token from Settings -> Local API>"
BASE="http://127.0.0.1:40325"

# Start a Profile and retrieve its CDP WebSocket URL
curl -s -X POST "$BASE/profiles/<profile-id>/start?cdp=true&headless=false" \
  -H "Authorization: Bearer $TOKEN" | jq .

# Stop the Profile
curl -s -X POST "$BASE/profiles/<profile-id>/stop" \
  -H "Authorization: Bearer $TOKEN"
```

Endpoints cover Profiles (create, temporary, edit, delete, start, stop, list running), Proxies (add, test, delete, list), Extensions, Bookmarks, Trash, Fingerprint generation/library, Folders, Cookies, and Automation projects/runs. See [openapi.yaml](openapi.yaml) for the complete request and response schemas.

<a id="mcp-server"></a>
### 3. MCP server

The bundled [Model Context Protocol](https://modelcontextprotocol.io) server (`monet`, package `monetbrowser-mcp`) exposes the Local API and browser CDP automation tools (`patchright`) to AI clients.

Download `monetbrowser-mcp.tar.gz` via **Settings -> Local API -> Download MCP** (or from [GitHub Releases](https://github.com/monet88/MonetBrowser/releases/latest)), install its Node dependencies, and register it with your MCP client. See [mcp/README.md](mcp/README.md) for the full tool list and HTTP mode.

```json
{
  "mcpServers": {
    "monet": {
      "command": "node",
      "args": ["/ABSOLUTE/PATH/mcp/index.js"],
      "env": {
        "MONET_API": "http://127.0.0.1:40325",
        "MONET_TOKEN": "<Bearer token from Settings -> Local API>"
      }
    }
  }
}
```

### 4. Team spaces and sync (self-hosted)

**Team spaces** let multiple people share Profiles, proxies, folders, tags, bookmarks, extensions, and automation projects through a server you host yourself. **Personal sync** uses the same server to keep your own Profiles synchronized across computers.

#### Run `monetbrowser-team-server`

With Docker:

```bash
docker run -d --name monetbrowser-team --restart unless-stopped \
  -p 8787:8787 -v monetbrowser-team:/data \
  -e MONET_TEAM_NAME='My team' \
  -e MONET_TEAM_BIND=0.0.0.0:8787 -e MONET_TEAM_DATA_DIR=/data \
  ghcr.io/monet88/monetbrowser-team-server:latest
docker logs monetbrowser-team
```

Or download `monetbrowser-team-server` for Linux x64 / arm64, macOS arm64, or Windows x64 from [GitHub Releases](https://github.com/monet88/MonetBrowser/releases/latest):

```bash
chmod +x ./monetbrowser-team-server
MONET_TEAM_NAME='My team' MONET_TEAM_BIND=0.0.0.0:8787 \
  MONET_TEAM_DATA_DIR=./team-data ./monetbrowser-team-server
```

On first start, the server prints an admin invite (`http://...#...`). Open the space switcher in MonetBrowser, choose **Join a team...**, and paste the invite (or use **Create a team...** in the app for copy-ready commands). Run `monetbrowser-team-server --print-invite` at any time to generate a fresh admin invite.

| Variable | Default | Meaning |
| --- | --- | --- |
| `MONET_TEAM_BIND` | `127.0.0.1:8787` | Address and port to listen on (`0.0.0.0:8787` for remote clients). |
| `MONET_TEAM_DATA_DIR` | `./data` | Directory holding `team.sqlite` and `server.key`. |
| `MONET_TEAM_NAME` | `Team` | Team display name (read on first start). |
| `MONET_TEAM_TRASH_DAYS` | `30` | Retention window in days for deleted team items. |
| `MONET_TEAM_PUBLIC_URL` | `http://` + bind address | Public base URL embedded in generated invites when behind NAT or a reverse proxy. |

Connections use built-in mutual TLS + pinned server key verification (`monet-tls/1`, `monet-wire/1`), so plain HTTP on an IP address works over the internet without an external TLS proxy. Back up `team.sqlite` and `server.key` together.

---

## Licensing

MonetBrowser is licensed under the **MIT License**. See [LICENSE](LICENSE) (`ui-kit` is under [ui-kit/LICENSE](ui-kit/LICENSE)).
