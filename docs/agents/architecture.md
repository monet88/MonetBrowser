# Architecture & Build Invariants

Unwritten repository constraints not obvious from a single manifest or config file.

## 6 Independent Cargo Trees

There is no root `Cargo.toml` workspace. Always pass `--manifest-path` to `cargo`:

- `src-tauri/Cargo.toml` — desktop launcher
- `team-server/Cargo.toml` — self-hosted team sync server
- `crates/team-model/Cargo.toml` — shared team permission model
- `crates/team-wire/Cargo.toml` — shared team wire framing
- `docs/automation-module-example/Cargo.toml` — WASM automation module example
- `docs/automation-module-example/harness/Cargo.toml` — WASM automation module test harness (own `[workspace]`)

Share `CARGO_TARGET_DIR` across worktrees so parallel builds do not duplicate multi-GB `target/` directories.

## UI Kit Build Prerequisite

`npx tsc --noEmit` and `npm run check:strip` resolve `@monet/ui-kit` from `ui-kit/dist/`. Run `npm run build:ui-kit` on a fresh checkout (or `npm run kit:build` after editing `ui-kit/`) before running `tsc` or `npm run check`.

## Hidden Cross-File Rust Test Guards

- **`src-tauri/src/space/doors.rs`**: Embeds `lib.rs`, `api.rs`, `reset.rs`, and `migrate.rs` via `include_str!` and checks commands/routes against `ENFORCED`. Update `doors.rs` whenever adding, renaming, or removing Tauri commands, Local API routes, or those embedded files.
- **`src-tauri/src/space/client.rs`**: Maintains `OTHER_TRAFFIC` listing Rust source files that perform outbound HTTP. Update it when adding or deleting Rust modules that make HTTP calls.

## Verification & Hooks

`package.json` exposes `check`, `check:strip`, and `check:mcp`. Enable the repo's pre-commit hook once per clone with `git config core.hooksPath .githooks`.
