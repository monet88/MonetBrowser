# MonetBrowser

Desktop app for managing anti-detect browser identities: creating them, binding proxies, editing fingerprints and starting Profiles in Chromix or Google Chrome. Targets Windows x64 for the desktop launcher.

## Context pointers

- **Issue tracker**: GitHub Issues at `monet88/MonetBrowser` (`gh -R monet88/MonetBrowser`). See `docs/agents/issue-tracker.md`.
- **Triage labels**: Five canonical triage labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.
- **Domain docs**: `GLOSSARY.md` and `docs/adr/` — read before exploring or naming concepts. See `docs/agents/domain.md`.
- **Architecture & build invariants**: 6 independent Cargo trees, `ui-kit` build prerequisite, hidden test guards, and local pre-commit hook. See `docs/agents/architecture.md`.
- **Coding standards (review)**: Repo judgement rules enforced during code review. See `CODING_STANDARDS.md`.
- **Contributing & upstream sync**: Local git setup, verification gates, and conflict-safe upstream cherry-pick workflow. See `CONTRIBUTING.md`.
- **Code intelligence (GitNexus)**: Optional graph tools (`query`, `context`, `impact`, `detect_changes`) for call graphs and blast radius; treat `risk: UNKNOWN` or `PARTIAL RESULT` as unresolved and confirm with text search. See `.claude/skills/gitnexus-guide/SKILL.md`.
- **New Rust crates/modules**: Run `rust-skill-selector` before introducing a new Rust tool, crate, or module.
