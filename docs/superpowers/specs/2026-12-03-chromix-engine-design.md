# Adopt Chromix as the ShardBrowser Engine

## Goal

Replace ShardX with Chromix as the default Engine, and let users choose their installed Google Chrome for local Profiles. Keep the Rust/Tauri launcher, React/TypeScript interface, and existing Local API and Sync contracts. Start on Windows x64; the replacement release must also pass on macOS ARM64 and Linux x64. Do not rewrite the UI, add a Node or Python runtime, or distribute Google Chrome.

## Approaches

- **Selected: change the Engine boundary in the existing launcher.** Reuse the Profile store, Session lifecycle, permissions, and interface. Engine-specific launch settings and user data compatibility still need explicit work.
- **Rewrite the launcher and interface in Rust.** Rejected: this would replace a backend already in Rust and add UI regressions without solving Engine or Profile compatibility.
- **Set a custom executable path and leave the rest alone.** Useful for a startup probe only. The custom path changes the executable, not ShardX-specific arguments or the Profile migration behavior.

## Launch and distribution

`src-tauri/src/launch.rs` already routes Starts from the interface, Local API and automation through a shared launch path. Keep that path in charge of permissions, leases, cancellation, and Session tracking. Translate a Profile into inputs for the selected Engine at that boundary. Keep the persisted Profile independent of the command line; do not send one Engine's private flags to another or silently ignore settings required for a safe Start. Verify actual Engine behavior rather than treating successful process startup as compatibility.

Use the full upstream Chromix release bundle, started by the launcher as a separate process; do not rebuild Chromium or put the SDK on the launch path. [Chromix 157.0.8103.78](https://github.com/xiaozhou26/Chromix/releases/tag/v157.0.8103.78) is the first candidate, not a release commitment. Its release assets cover all three target platforms and its published acceptance is incomplete. Use explicit release and platform artifacts with expected digests in ShardBrowser's Engine manifest, not an upstream `latest` lookup. Reuse staged installation and recovery in `src-tauri/src/runtime.rs`; verify integrity before activation, and review provenance, platform signing requirements, and redistribution terms before publishing a bundle.

## Browser engine setting

Add **Settings → Browser engine**, a choice stored on this computer: **Chromix (default)** or **Google Chrome**. Use the managed bundle for Chromix and an installed Google Chrome for Chrome. Let the user select the executable when Chrome is not found. If Chrome is missing or invalid, show how to fix the selection; do not fall back to Chromix. Do not treat a pre-existing custom executable path as a Chrome selection.

Apply a change to the next Start, without restarting or moving any running Session. All Start entry points use the same choice, but Stop still acts on the actual running Session. A Profile keeps its ID and proxy assignment across Engines and still permits at most one live Session. Each Engine gets its own ShardBrowser-owned browser-data directory. Chrome starts with fresh browser data on first use and keeps its own cookies and storage thereafter. It never opens the user's regular Chrome directory or copies data from Chromix.

Both directories follow the same Profile's existing protection, data-root moves and Trash lifecycle. Choosing an Engine does not grant access to data that was previously locked.

Google Chrome is for unsynced personal Profiles. A synced or team Profile requires Chromix; explain this before Start, without silently falling back, disabling Sync, or sending Chrome data into the existing archive. Chrome does not use Chromix fingerprint settings. Keep those settings intact for the next Chromix Start and make their inactivity clear. If the requested network routing or a required launch capability cannot be honored in Chrome, refuse that Start with a reason rather than using a direct connection or weakening a permission.

## Profile cutover and recovery

The current Engine is Chromium 158. Treat the candidate's Chromium 157 as a downgrade even if it starts with an empty directory. Never open the original user-data directory with the candidate. Test a copy made while the Profile is stopped and, for Sync or team Profiles, under the existing ownership rules. Test freshly created Profiles separately. Preserve Profile IDs, metadata, proxy assignments and settings; write any Engine-specific conversion only to the candidate copy. Do not use the existing version-driven configuration migration as proof that cookies, login state, or browser storage will survive.

A manual migration test has already preserved cookies, login state, and saved passwords in one case. Qualify the integrated launcher and supported platforms separately.

Promote the candidate copy only after verification, while holding exclusive access to the stopped Profile. Retain the original settings and user data together with the known-good launcher/Engine combination, so rollback never means opening a Chromix-written directory in ShardX. Preserve the existing encryption and permissions of protected Profiles during conversion and recovery. If rollback follows new activity, keep the Chromix-side data separately and explain that it is not merged into the restored Profile automatically. A failed conversion leaves the original launchable and says what did not carry over.

A copy used for validation must not publish through Sync or a team server. Verify that eligible devices can exchange session archives and that existing ownership rules still prevent concurrent Sessions. Do not switch a synced or team Profile while another eligible client can open or publish incompatible state; if a safe cutover cannot be demonstrated, it blocks a general replacement release.

## Acceptance

| Gate | Evidence required |
|---|---|
| Windows x64 first | On a clean install, verify bundle install, Engine startup, restart and stop, plus interrupted install recovery. A repeated Start cannot create a second Session for the same Profile. |
| Engine choice | Verify that the selection persists and applies on the next Start from the interface and Local API. Switch back and forth on one local Profile: running Sessions are unaffected, a second Start is refused, and each Engine resumes only its own data. Check missing or invalid Chrome, Chrome-only storage isolation, unhonored proxy settings, and Chrome Starts refused for synced and team Profiles. |
| Profile compatibility | On non-production fixtures, verify old and new Profiles keep the expected metadata, configured network routing, authenticated state for a test site, cookies, saved passwords, browser storage and extensions after restart. Include protected Profiles, denied/cancelled Starts, and a failed conversion that still permits original-engine recovery. |
| Existing entry points | Verify interface and Local API Start/Stop and a representative existing automation flow, using fixtures. Compare existing Engine-dependent product controls against the candidate; any required behavior without an equivalent is a release blocker, not a silent downgrade. |
| Sync and teams | Exercise handoff on two clients, incompatible or old clients, and abort/recovery without overwriting the last good archive or weakening permissions. |
| Replacement release | Run the same relevant gates on Windows x64, macOS ARM64 and Linux x64 with the exact promoted packages. Record the package version and the results for each platform, including a tested rollback. |

A failed compatibility gate does not authorize dropping a feature, overwriting original data, or switching to an untested package. If a newer Chromix candidate avoids the downgrade, repeat the relevant checks against that exact candidate before promotion.
