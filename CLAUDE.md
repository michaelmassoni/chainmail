# Satchel

A minimal native email app: Rust core, GTK4 + libadwaita desktop app. App ID
`io.github.michaelmassoni.Satchel`, binary `satchel`. Read `docs/decisions.md` before changing
behaviour, and `docs/development.md` for commands.

- **Scope:** email only. No calendar, address book, chat, RSS, filters, PGP or telemetry.
- **`core/` owns all mail logic** and never imports GTK. `desktop/` only draws and calls it.
  `android/` does the same through `ffi/`.
- **Secrets** live in the keyring, wrapped in `Secret`. Never log them, or any mail content.
- **Never commit** real mail, real addresses or Google client files. Fixtures are invented.
- **Never lose or double-send mail:** no permanent deletes, no automatic retry after a message
  may have been handed to the server.
- **Before each commit:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, all inside `nix develop -c`.
- **Screenshots** run in headless weston (see `docs/development.md`), not on the user's desktop.
