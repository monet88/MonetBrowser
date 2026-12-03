# Use Chromix as the managed Engine

Keep the Rust/Tauri launcher and its React interface. Use a separately versioned Chromix bundle as the managed Engine instead of rewriting the launcher or treating Chromix as only a custom executable: MonetBrowser still owns Profiles, Session permissions, and rollback.

Google Chrome is an optional Engine for unsynced personal Profiles. Keep the choice on this computer and keep the two Engines' browser data separate: users can switch without mixing data formats, changing Profile IDs, or changing the Sync archive contract.

An Engine update can change the user data that a Profile can open. Promote a new Engine only against verified Profile copies, and retain the last known-good Engine and original data together. See the [migration design](../superpowers/specs/2026-12-03-chromix-engine-design.md) for the release gates.
