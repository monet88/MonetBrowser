# Contributing to MonetBrowser

MonetBrowser targets **Windows x64** for the desktop launcher (and supports self-hosted Linux/Docker/Windows builds for `monetbrowser-team-server`). See [`CODING_STANDARDS.md`](CODING_STANDARDS.md) for code-review rules and [`docs/agents/architecture.md`](docs/agents/architecture.md) for the 6-tree Cargo layout and hidden test guards.

## One-Time Local Setup

```powershell
git config core.hooksPath .githooks
git config --local rerere.enabled true
git config --local merge.conflictStyle zdiff3
git config --local diff.algorithm histogram
```

- `core.hooksPath .githooks` enables the pre-commit check (`check:brand`, `check:classes`, `lint`).
- `rerere.enabled` remembers prior conflict resolutions so recurring upstream hunks resolve automatically.
- `merge.conflictStyle zdiff3` shows common ancestor + ours + theirs, making brand renames easy to separate from real upstream logic changes.
- `diff.algorithm histogram` reduces spurious conflict hunks around moved code.

## Pulling Updates from Upstream

MonetBrowser is a clean-break fork (see ADR-0002 in [`docs/adr/`](docs/adr/)) with hundreds of rebranded files and removed legacy modules. **Do not run `git merge upstream/main` or `git rebase upstream/main` directly**; cherry-pick selected commits instead.

1. Pin a local bookmark tag once at the last reviewed upstream commit:
   ```powershell
   git tag upstream-synced upstream/main
   ```
2. Fetch and inspect new upstream commits (excluding removed top-level areas):
   ```powershell
   git fetch upstream
   git log --oneline --no-merges upstream-synced..upstream/main -- ':!sdks' ':!src-tauri/src/psapi.rs'
   ```
   Skip commits that only touch removed commercial proxy UI, retired legacy engines, or macOS/Linux-only desktop code.
3. Cherry-pick desired commits onto a short-lived branch:
   ```powershell
   git checkout -b sync/upstream-YYYY-MM-DD main
   git cherry-pick -x <commit-sha>
   ```
4. Resolve any brand or path conflicts in favor of MonetBrowser conventions (`MonetBrowser`, `MONET_*`, `monet.*`, `@monet/ui-kit`, `monet-wire/1`), then run the verification gates below.
5. After merging into `main`, advance the local bookmark tag:
   ```powershell
   git tag -f upstream-synced upstream/main
   ```

## Keeping Future Syncs Low-Conflict

- **Avoid gratuitous churn in upstream-shared core modules** (`src-tauri/src/`, `src/`, `team-server/`, `ui-kit/`): do not run whole-file reformatting, import resorting, or opportunistic renames outside the exact lines your change owns.
- **Keep MonetBrowser-only changes isolated**: branding, icons (`src-tauri/icons/`), Windows-only CI/release workflows (`.github/workflows/`), `scripts/check-brand.mjs`, and repo docs stay separate from shared launcher logic whenever possible.
- **Never reintroduce retired brand tokens or legacy engines**: `npm run check:brand` runs on every commit and in CI to catch accidental carry-over from upstream patches.

## Verification Before Commit / PR

```powershell
npm run build:ui-kit   # required once on a fresh checkout or after ui-kit/ edits
npm run check
npm run check:strip
npm run check:mcp
```

For Rust changes, run targeted tests or clippy with `--manifest-path` (see [`docs/agents/architecture.md`](docs/agents/architecture.md)) and `RUSTFLAGS="-D warnings"`.
