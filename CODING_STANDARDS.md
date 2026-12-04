# Coding Standards

Judgement rules checked during code review (in addition to `npm run check` and `cargo test`, which enforce syntactic and token rules automatically).

- **Delete obsolete tests with removed code**: When removing a feature or engine, delete the production code and its obsolete tests together; never gate dead production helpers behind `#[cfg(test)]` solely to keep legacy tests compiling.
- **Honor clean-break ADRs end to end**: When an ADR specifies a clean break (such as ADR-0002), remove retired fields simultaneously across Rust structs, TypeScript types, IPC payloads, and `src/dev/mock/fixtures.ts` instead of keeping unused legacy fields.
- **Keep security and E2E assertions host-independent**: Never weaken test assertions or add developer-machine domains, paths, or local proxy/ad-blocker hosts to pass tests on one workstation; fix the host environment instead.
- **Extract shared transactional filesystem helpers**: When two code paths repeat a multi-step temporary-directory, unseal, rename, and rollback sequence (as in `src-tauri/src/space/local/protect.rs`), extract one shared helper so cleanup stays consistent.
- **Keep CI workflow conditionals DRY**: Compute conditional build flags once (for example via step outputs) rather than duplicating branch logic across signed/unsigned jobs.
- **Write cross-platform scripts and tests**: Normalize `path.relative` outputs to `/` before regex or allowlist comparisons, avoid POSIX-only inline env syntax (`KEY=VAL cmd`) or `touch` in npm/Playwright scripts, and avoid OS-specific path separators in Rust test matchers.
- **Minimize diff churn in upstream-shared modules**: Do not reformat untouched lines, resort imports, or rename existing symbols in core shared files (`src-tauri/src/`, `src/`, `team-server/`, `ui-kit/`) outside the exact scope of your change; keep MonetBrowser-specific overrides isolated so upstream `git cherry-pick` stays low-conflict (see `CONTRIBUTING.md`).
