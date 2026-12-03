# Rebrand as MonetBrowser, drop the ShardX engine, and cut all ProxyShard dependencies

Forked launcher development moves to `monet88/MonetBrowser` under the **MonetBrowser** brand (`com.monet.browser`, slug `monetbrowser`, env prefix `MONET_*`, UI kit `@monet/ui-kit`, sub-windows `MonetBrowser Fleet` and `Monet Helper`, reset to version `1.0.0`). Remove the proprietary `ShardX` engine and its exclusive features (`Start in sync` / `sync-panel` and ShardX-only CDP domains), making Chromix the sole managed Engine alongside optional local Google Chrome. Remove all ProxyShard commercial surfaces (Account & Shop, trial offers, proxy purchase links, automation ProxyShard proxy-picker, `psapi`), Google Analytics telemetry, public `sdks/`, and all Cloudflare R2 / `ProxyShard/ShardBrowser` URLs and signing keys.

Use a clean break for storage directories (`monetbrowser`), `localStorage` keys (`monet.*`), environment variables (`MONET_*`), Windows WiX `upgradeCode`, and team-sync wire headers/protocol names (`X-MonetBrowser-*`, `monet-tls/1`, `monet-wire/1`, `application/vnd.monet.session`) without auto-migration or legacy aliases, while keeping the Local API structure and default port `40325`. Deliver MCP archives (`monetbrowser-mcp.tar.gz`) and optional fingerprint starter archives from `monet88/MonetBrowser` GitHub Releases so first run succeeds cleanly without an external CDN.

## Considered Options

- **Keep `ShardX` as an optional legacy engine to preserve `Start in sync`:** rejected because it preserves binary downloads from ProxyShard's R2 CDN (or forces maintaining a custom Chromium fork) and contradicts full brand and runtime independence.
- **Auto-migrate data from `shardx-launcher` and keep legacy env/wire aliases:** rejected because carrying backward-compatibility shims preserves Shard identifiers inside the new codebase; leaving the old directory untouched on disk lets users copy profiles manually when desired.
- **Keep `sdks/` and GA4 telemetry rebranded:** rejected to avoid maintaining unused public SDK packages and third-party telemetry infrastructure.

## Consequences

- `Start in sync` is unavailable until or unless multi-window input mirroring is built natively for Chromix.
- Existing `shardx-launcher` profiles, proxies, and external integrations (such as MCP clients or scripts using `SHARDX_*`) will not load automatically into `MonetBrowser`; users migrate profile data manually and point callers at `MONET_*` while keeping Local API port `40325`.
- Signed auto-updates remain inactive until a fresh minisign keypair is generated and configured in `tauri.conf.json` and `TAURI_SIGNING_PRIVATE_KEY` on `monet88/MonetBrowser` (release version checks still work against GitHub Releases).
- MIT copyright attribution retains the upstream `Copyright (c) 2026 ShardBrowser` notice alongside `Copyright (c) 2026 Monet` in `LICENSE`.
