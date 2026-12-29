# Chainmail

A minimal native email app for Linux (Rust core, GTK4 + libadwaita) and Android (Kotlin, Compose, on
the same core). App ID `io.github.michaelmassoni.Chainmail`, binary `chainmail`.

Read before working:
- `docs/decisions.md`: why it behaves as it does. Read before changing behaviour, and add to it after
- `docs/development.md`: where things are, commands, tests, releasing
- `docs/android-testing.md`: the emulator and a pretend mail server
- `docs/roadmap.md` and `docs/comparison.md`: what's left, and ranked ideas. None are agreed yet

- **Scope:** email only. No calendar, address book, chat, RSS, filters, PGP or telemetry.
- **`core/` owns all mail logic** and never imports GTK. `desktop/` only draws and calls it.
  `android/` does the same through `ffi/`.
- **Secrets** live in the keyring, wrapped in `Secret`. Never log them, or any mail content.
- **Never commit** real mail, real addresses or Google client files. Fixtures are invented.
- **Never lose or double-send mail:** no permanent deletes, no automatic retry after a message
  may have been handed to the server.
- **Before each commit:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, all inside `nix develop -c`. For `core/` or `ffi/`, the bridge's checks too
  (`docs/development.md`, Android).
- **Screenshots** run in headless weston (see `docs/development.md`), not on the user's desktop.
