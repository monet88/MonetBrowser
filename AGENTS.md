# MonetBrowser

Desktop app for managing anti-detect browser identities: creating them, binding proxies, editing fingerprints and starting Profiles in Chromix or Google Chrome.

## Agent skills

### Issue tracker

GitHub Issues at monet88/MonetBrowser (via `gh` CLI). See `docs/agents/issue-tracker.md`.

### Triage labels

Default five canonical triage labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` at repo root + `docs/adr/`. See `docs/agents/domain.md`.

### Rust work

When working with Rust (src-tauri, team-server, crates/team-model, crates/team-wire, docs/automation-module-example, any new crate or tool in rust), use the installed Rust skills from `actionbook/rust-skills` for the matching concern: ownership/borrow errors → `m01-ownership`, mutability/interior mutability → `m03-mutability`, trait bounds/generics → `m04-zero-cost`, Result/anyhow error handling → `m06-error-handling`, tokio/async/Send-Sync → `m07-concurrency`, code review → `m15-anti-pattern` + `unsafe-checker` (any `unsafe`/FFI code, always), style/naming → `coding-guidelines`. Before a new Rust tool, crate, or module, run the `rust-skill-selector` flow to pick and install any additional skills the task needs.

<!-- gitnexus:start -->
## GitNexus — Code Intelligence

This project is indexed by GitNexus as **MonetBrowser** (32858 symbols, 103362 relationships, 1203 execution flows).

> Index stale? Run `node D:/GitNexus/charybdis-0ffbb589e4f9/run.cjs analyze --index-only`. No `D:/GitNexus/charybdis-0ffbb589e4f9/run.cjs`? Bootstrap with `npx`, `bunx`, or `pnpm dlx`; e.g. `bunx gitnexus@latest analyze` (#1939).
> On query/context/impact/cypher object results, read staleness.status and branch/lastCommit. Re-analyze only for behind or diverged — current is clone HEAD, not main.

### Always Do

- **MUST run impact before editing.** Use `impact({target: "symbolName", direction: "upstream"})` or `node D:/GitNexus/charybdis-0ffbb589e4f9/run.cjs impact "symbolName" --direction upstream --repo .`; report callers/processes/risk. Never substitute grep for graph analysis.
- **MUST analyze changes before commit.** Run `detect_changes({scope: "all"})` or `node D:/GitNexus/charybdis-0ffbb589e4f9/run.cjs detect-changes --scope all --repo .`. `partial: true` or `truncated: true` is not a clean check — a zero means unseen, not unaffected; re-run it. For regression review, fetch target branch "main" from its remote; compute its merge base with the reviewed HEAD and pass that SHA to `detect_changes({scope: "compare", base_ref: "<merge-base SHA>"})` or `node D:/GitNexus/charybdis-0ffbb589e4f9/run.cjs detect-changes --scope compare --base-ref "<merge-base SHA>" --repo .`.
- MUST warn on HIGH/CRITICAL `risk` pre-edit; never use `riskSharedAxes` to waive a HIGH/CRITICAL `risk` warning. Compare File/symbol: MCP File omits axes; Graph-RAG expands File.
- **MUST treat `risk: UNKNOWN` as unresolved, not as low.** An empty caller set is not evidence the symbol is unused — it can also mean the callers are not resolvable by the index (plain-object property access, dynamic dispatch, cross-language calls). `impact` pairs `UNKNOWN` with a `riskNote` saying so. Confirm with a text search before treating the symbol as safe to change or delete; do not proceed on the strength of a zero.
- **MUST use `query({search_query: "concept"})` for concepts/flows, `context({name: "symbolName"})` for a named symbol, or `impact` for blast radius, on read-only callers, dependencies, imports, or execution flow.** Graph first; text search only for empty/`UNKNOWN`/literals.
- For security review, `explain({target: "fileOrSymbol"})` lists taint findings (source→sink flows; needs `analyze --pdg`).

### Never Do

- NEVER edit a function, class, or method before MCP/CLI impact analysis.
- NEVER ignore HIGH or CRITICAL risk warnings from impact analysis, and never read `UNKNOWN` as an all-clear — it means the walk could not answer, which is the one verdict that requires confirming by other means.
- NEVER rename symbols with find-and-replace — use `rename` with `dry_run: true`, review semantic spans and coverage, then apply with `dry_run: false` and its `plan_token`.
- NEVER commit before MCP/CLI graph change analysis.

### Resources

| Resource | Use for |
| --- | --- |
| `gitnexus://repo/MonetBrowser/context` | Codebase overview, check index freshness |
| `gitnexus://repo/MonetBrowser/clusters` | All functional areas |
| `gitnexus://repo/MonetBrowser/processes` | All execution flows |
| `gitnexus://repo/MonetBrowser/process/{name}` | Step-by-step execution trace |

### CLI

| Task | Read this skill file |
| --- | --- |
| Understand architecture / "How does X work?" | `.claude/skills/gitnexus-exploring/SKILL.md` |
| Blast radius / "What breaks if I change X?" | `.claude/skills/gitnexus-impact-analysis/SKILL.md` |
| Trace bugs / "Why is X failing?" | `.claude/skills/gitnexus-debugging/SKILL.md` |
| Rename / extract / split / refactor | `.claude/skills/gitnexus-refactoring/SKILL.md` |
| Tools, resources, schema reference | `.claude/skills/gitnexus-guide/SKILL.md` |
| Index, status, clean, wiki CLI commands | `.claude/skills/gitnexus-cli/SKILL.md` |

<!-- gitnexus:end -->
