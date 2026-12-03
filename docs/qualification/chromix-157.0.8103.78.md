# Chromix v157.0.8103.78 Qualification Record

- **Pinned Release Tag:** `v157.0.8103.78` (`https://github.com/xiaozhou26/Chromix/releases/download/v157.0.8103.78/...`)
- **Default Engine Feature (`chromix-default`):** **OFF** (kept disabled in `src-tauri/Cargo.toml` until cross-platform hardware gates `#7` macOS ARM64 and `#8` Linux x64 pass and capability gaps below are signed off).
- **Host Qualified:** Windows 11 x64 (`x86_64-pc-windows-msvc`), Rust `1.100.1`, system Google Chrome `158.0.8127.38` (`C:\Program Files\Google\Chrome\Application\chrome.exe`).

## 1. Release Assets & Integrity

| Platform | Asset | Manifest Size (bytes) | Manifest SHA-256 | Hardware Status |
|---|---|---|---|---|
| `win-x64` | `chromix-win-x64.zip` | `216671038` | `ba5be91a09df9648f665ae9a6b680b512568543b3e46518aff46e0b5cab98557` | **VERIFIED** (downloaded, byte-size and SHA-256 matched, extracted `chrome.exe` `157.0.8103.78` `4037120` bytes + `chrome.dll` `157.0.8103.78`) |
| `mac-arm64` | `chromix-mac-arm64.zip` | `215468069` | `10ba5c73f41b0bed6cdde8f4e0fab8c1515a3b67a18d884b05c78d6f6379d708` | **NOT_PROVEN** (requires Apple Silicon macOS hardware `#7`) |
| `linux-x64` | `chromix-linux-x64.zip` | `259359983` | `d87a3260d0395bc3388c49f5d07a09bb239cc43a1a6462e6a37f8c15859aaf9b` | **NOT_PROVEN** (requires Linux x64 desktop hardware `#8`) |

## 2. Verified Live & Automated Checks (Windows x64)

### 2.1 Live Windows x64 Harness (`live_e2e::chromix_qualification` -- `ok`, `52.25s`)

Executed with `--no-default-features --lib` (Windows Common Controls v6 SxS manifest enabled) against real `chromix-win-x64.zip` (`157.0.8103.78`, `SHARDX_CHROMIX_ZIP` required), real Google Chrome (`158.0.8127.38`), real `shardbrowser-team-server.exe`, local test HTTP site, HTTP proxy, HTTP Basic-auth proxy, and SOCKS5 username/password proxy in isolated temporary storage (`%APPDATA%\shardx-launcher` and `%LOCALAPPDATA%\Google\Chrome\User Data` untouched):

- **W1 (Integrity & Swap Recovery -- PASS):** Verified `chromix-win-x64.zip` exact size (`216671038` bytes) and SHA-256 (`ba5be91a09df9648f665ae9a6b680b512568543b3e46518aff46e0b5cab98557`), extracted `chromix/` prefix into `runtime/Chromix-Windows`, exercised `runtime::recover_at_start()` on both unfinished swap rollback (`.Chromix-Windows.old` + `done=false` journal + `.part`) and pending post-swap manifest settlement (`done=true` journal), and verified `status_for(Chromix).installed == true` with `installed_browser_etag == Some("ba5be91a09df9648f665ae9a6b680b512568543b3e46518aff46e0b5cab98557")`. (`runtime::swap::stage` / `swap::swap` are module-private to `runtime.rs` and verified directly in `runtime::chromix_runtime_tests::*` and `runtime::swap::tests::*`.)
- **W2 (Cross-Engine Isolation & Session Lifecycle -- PASS):** Launched unsynced personal profile on Chromix (`user-data-chromix/<id>`, `settings.browser_path` ignored, `user-data-chrome/<id>` absent), switched Settings to Google Chrome and verified Chrome auto-discovery, owned `--user-data-dir` (`user-data-chrome/<id>`), `Default/Preferences` `webrtc.ip_handling_policy == "disable_non_proxied_udp"`, empty initial site state (`Ok(([], {}))`), in-flight Settings switch keeping Chrome alive, duplicate Start refusal, `Stop` closing tracked Chrome PID, and Chromix resuming its own cookies/localStorage without cross-engine leakage.
- **W3 (Chrome Refusals & Chromix Authenticated Proxies -- PASS):** Asserted exact refusal messages for Chrome missing executable (`does not exist`), Chromix binary misconfigured as Chrome (`Executable is not Google Chrome (Product: Chromium, Company: The Chromium Authors)`), authenticated proxy (`proxies that require authentication`), and `webrtc=block` (`WebRTC "block" policy`); verified Chromix routed multiple sequential requests over authenticated HTTP proxy via `proxy_relay` (`res1=Ok(())`, `res2=Ok(...)`, `auth_hits=3` `AUTH-OK` with keep-alive/reused auth) and authenticated SOCKS5 proxy via `CHROMIX_SOCKS5_AUTH` (`SOCKS5-AUTH-OK`).
- **W4 (Local API, Standard CDP, Protected Profile, Move & Trash -- PASS):** Verified `POST /profiles/:id/start` (`200` + live CDP URL) and `POST /profiles/:id/stop` (`200`, `stopped=true`); verified standard CDP flow (`Page.navigate` / `Runtime.evaluate` reading `document.title == "live"`); verified `profile_protect` sealed both `user-data-chromix/<id>` and `user-data-chrome/<id>`, refused wrong password, unlocked/re-sealed across Chromix Start/Stop, survived `migrate::run_with` (`data_root` move), and verified `profile_delete` + `trash_restore` removed and restored both engine directories.
- **W5 (ShardX 158 -> Chromix 157 Verified-Copy Migration & Rollback -- PASS):** Migrated synthetic ShardX 158 profile fixture (`Cookies` v25, `Login Data`, `History`, `Local Storage`, unpacked extension) and launched real Chromix 157 reading `srv_mig=from158`, verified `.chromix-migrated.json` receipt, verified protected ShardX fixture migrated to `protected/<id>.chromix.data`, verified corrupt `Default/History` aborted migration cleanly with SQLite integrity error (`Error code 26`) without creating `user-data-chromix/<id>`, and verified rollback preserved the original ShardX v25 database intact separately from Chromix data.
- **W6 (Two-Client `team-server`, Sync, `FORMAT == 1` Rejection & Abort Recovery -- PASS):** Verified Chromix team profile upload bumped `session_rev=1` (`min_session_format=2`), Device B Chromix resumed Device A team cookies/localStorage, `FORMAT == 1` (`X-ShardBrowser-Session-Formats: 1` and omitted header) `/lease` and `/session` requests were rejected with `426 Upgrade Required`, Chrome refused both team and synced personal profiles, Device A -> Device B Personal Sync Chromix handoff preserved cookies/localStorage, and corrupt `format=1` `History` session upload on `PT_ABORT` aborted Device B Chromix launch with SQLite integrity error, released the lease (`open_on=null`), and preserved `session_rev=1`.

### 2.2 Frontend, Static, & Unit Suites

- **Playwright E2E (`e2e/settings-engine.spec.ts`, `e2e/settings.spec.ts`, `e2e/settings-save.spec.ts`):** `36 passed, 0 failed` against isolated Vite mock server (`VITE_MOCK=1`, `E2E_PORT=1422`, `--workers=3`).
- **Frontend & Repo Static Gates:** `npm run check:i18n` (`3612 keys`), `npm run check:errors`, `npm run lint` (including `check-allowlist.mjs`), `npm run build` (`tsc && vite build`), `npx tsc --noEmit`, `npm run test:scripts` (`77 passed`), `npm run test:unit` (`106 passed, 0 failed`), `npm run check:contrast` (`2416 pairs OK`), and `npm run check:colors` all passed. `npm run check:classes` exited non-zero solely on 10 pre-existing token rule breaks and 3 stale allowlist entries in `BlockPicker.tsx`, `BlockCanvas.tsx`, and `ui-kit/src/components/DataList/index.tsx` (zero errors in M6 files).
- **HTTP Boundary Guard (`space::client::tests::no_http_outside_client`):** **PASS**.
- **Team Workspace Crates:** `team-model` (`11 passed, 0 failed`), `team-wire` (`6 passed, 0 failed`), `team-server` (`210` lib + `3` main + `1` integration = `214 passed, 0 failed`).
- **Launcher Unit Suite (`src-tauri/Cargo.toml --no-default-features --lib`):** `518 passed; 11 failed; 9 ignored`, plus `proxy_relay::tests` `5/5` across 3/3 consecutive sequential runs. All 11 failures in the parallel `--lib` run are pre-existing Windows environment/macOS-path or local mock Web Store HTTP tests unrelated to Chromix:
  - `reset::tests::*` (5 tests asserting macOS `/Volumes/T7` path behavior on Windows)
  - `space::local::extensions::updates::tests::*` (6 local mock Web Store HTTP connection/timeout assertions under parallel suite load)

## 3. Observed Engine Capability Gaps vs ShardX (`158.0.8127.36`)

Inspected directly against extracted Chromix `chrome.dll` (`157.0.8103.78`) and live CDP session behavior:

| Capability / Control | ShardX `158` | Chromix `157.0.8103.78` | Mitigation / Impact in Launcher |
|---|---|---|---|
| `--shardx-sync-group` (Tab/Sync group) | Supported | **Absent** (`shardx-sync-group: false`) | Never emitted to Chromix or Chrome. |
| `--shardx-camera` (Virtual camera) | Supported | **Absent** (`shardx-camera: false`) | Never emitted to Chromix or Chrome. |
| `--shardx-helper` (Helper extension bridge) | Supported | **Absent** (`shardx-helper: false`) | Never emitted to Chromix or Chrome; Settings UI shows Chromix-only status/inactivity notice under Chrome mode. |
| `--shardx-change-ip` / `--shardx-bus` / `--shardx-profile-*` / `--shardx-android-media` / `--shardx-extension-library` | Supported | **Absent** (all `false`) | Omitted from Chromix/Chrome launch args. |
| `shardx-engine:load-extension-past-gates` marker (`runtime/caps.rs`) | Present | **Absent** (`false`) | `runtime::caps::loads_extensions_alone()` returns `false`; launcher keeps `--disable-extensions-except` flag when loading unpacked extensions. |
| Custom CDP `Traffic.setProxy` / `Traffic.observe` / `Traffic.mount` | Supported | **Absent** (live CDP `Traffic.setProxy` returned `-32601: 'Traffic.setProxy' wasn't found`) | `cdp.rs` / `runner.rs` return explicit unsupported error for `Traffic.*`. |
| Custom CDP `Motion.touch*` / `Motion.setOrientation` / `Script.run` | Supported | **Absent** | `runner.rs` / `cdp.rs` fall back to standard CDP (`Page.*`, `Input.*`, `Runtime.evaluate`) for navigation/click/type/script, and refuse `Motion.touch*` / `Motion.setOrientation`. |
| Custom TLS ClientHello (`tls.signature_algorithms`, `cipher_suites`) | Supported | **Absent** | Not translated to Chromix CLI flags (`chromix-*` / `CHROMIX_SOCKS5_AUTH` present); `ensure_profiles_migrated()` does not overwrite ShardX `158` profile TLS/UA fields when Chromix is active. |
| `CHROMIX_SOCKS5_AUTH` & `chromix-*` fingerprint flags | N/A (`--shardx-*`) | **Present** (`true` in `chrome.dll`) | Verified live on SOCKS5 auth proxy (`W3`); HTTP/HTTPS auth uses local `proxy_relay.rs` (`W3`). |

## 4. `NOT_PROVEN` Gates & Release Blockers for Cutover (`#9`)

1. **`src-tauri` Default `automation` Feature Build on This Windows Host -- `NOT_PROVEN`:** Building `src-tauri` with default features (`automation` -> `wreq`/`btls-sys`) failed pre-baseline because `nasm.exe` (`CMAKE_ASM_NASM_COMPILER`) is not installed on this Windows machine. Consequently, `runner.rs` / `cdp.rs` full automation runner execution under `feature = "automation"` was not compiled or run live on this host (verified standard CDP fallback via `live_e2e::harness::Cdp` under `--no-default-features` and code inspection of `cdp.rs` / `runner.rs`).
2. **macOS ARM64 Hardware Qualification (`#7`) -- `NOT_PROVEN`:** No Apple Silicon host available here. Must verify `chromix-mac-arm64.zip` (`157.0.8103.78`), `--use-mock-keychain` v10/v11 cookie migration, Gatekeeper/codesigning & notarization, macOS Chrome `.app` discovery (`Info.plist` `CFBundleIdentifier`), and rollback before `#9`.
3. **Linux x64 Hardware Qualification (`#8`) -- `NOT_PROVEN`:** No Linux x64 desktop host available here. Must verify `chromix-linux-x64.zip` (`157.0.8103.78`), Chromium sandbox execution without `--no-sandbox`, X11/Wayland launch, Linux Chrome ELF discovery, and rollback before `#9`.
