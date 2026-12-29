# Development

Run everything inside the dev shell: `nix develop -c cargo ...`.

| Part | What it is |
|---|---|
| `core/` | `satchel-core`: sign-in, IMAP, SMTP, keyring. No GTK |
| `cli/` | `satchel-probe`: checks a real Google account, read-only |
| `desktop/` | `satchel`: the GTK app |
| `ffi/` | `satchel-ffi`: the core for Kotlin, through UniFFI. A workspace of its own |
| `android/` | the Android app (Kotlin, Compose) |

## Where things are

| To change | Look in |
|---|---|
| Local mail, search, the queue of changes, Undo | `core/src/store.rs`. The database's versions are in `SCHEMA`: add a step, never edit one |
| Background work, one worker per account | `core/src/engine.rs` |
| Downloading | `core/src/sync.rs` |
| Telling the server about moves and marks | `core/src/actions.rs` |
| Sending, and never twice | `core/src/outbox.rs` |
| Reading and writing messages | `core/src/message.rs`, `core/src/compose.rs` |
| Leaving mailing lists | `core/src/unsubscribe.rs` |
| Accounts, preferences, account colours | `core/src/accounts.rs` |
| Desktop: list, message, sidebar, settings | `desktop/src/list.rs`, `reader.rs`, `sidebar.rs`, `preferences.rs` |
| What Android can call | `ffi/src/lib.rs`, `search.rs`, `writing.rs`. The Kotlin side is generated in the build |
| Android: what's on screen, and every action | `Model.kt` |
| Android: list and sidebar, bars and search, message | `MailList.kt`, `Bars.kt`, `Reader.kt` |
| Android: notifications, staying connected | `SatchelApp.kt`, `MailService.kt` |

A feature for both apps goes in `core/` first, then `desktop/`, then `ffi/` and `android/`.

## Checking the window without opening one

`SATCHEL_SCREENSHOT=out.png` saves the window and quits. `SATCHEL_EXIT_ON_READY=1` prints the
time to the first frame and quits. `SATCHEL_SIZE=420x720` sets the size. Run them off-screen:

    weston --backend=headless --renderer=gl --socket=satchel-test --width=1400 --height=900 &
    WAYLAND_DISPLAY=satchel-test SATCHEL_SCREENSHOT=out.png target/debug/satchel

Startup time is only meaningful for a release build on a real display.

## Tests

    nix develop -c cargo test --workspace                       # includes a private Dovecot server
    nix develop -c cargo test -p satchel-core -- --ignored      # needs internet and a keyring

Some tests need a display. This runs them off-screen, cut off from your real desktop, and saves
screenshots if given a folder:

    nix develop -c build-aux/ui-tests.sh [FOLDER]

## Demo mail

    cargo run -p satchel-core --example demo -- /tmp/demo 10000
    SATCHEL_DATA=/tmp/demo SATCHEL_OPEN=0 satchel

`SATCHEL_DATA` keeps everything in that folder and stays off the network and keyring, unless you
add or remove an account.
`SATCHEL_OPEN=2` opens the third conversation. `SATCHEL_SHOW` opens a dialog,
menu or window; `debug_run` in `window.rs` has the names.

## Where data lives

- `~/.config/satchel/`: accounts and the Google client file, readable only by you
- `~/.local/share/satchel/mail.db`: downloaded mail
- the desktop keyring: passwords and Google sign-ins

## Speed

Measured off-screen on 2026-12-28 (first frame, after a warm-up run): about 520 ms with 66
messages and 700 ms with 10,000 conversations. GTK's startup and the first draw are most of it.
For quick measuring builds use `cargo build --profile perf`; the package takes much longer.

## Android

The bridge is a workspace of its own, so the main checks miss it. Before committing a change to `core/`
or `ffi/`, also run:

    cd ffi && nix develop ..#android -c sh -c 'cargo fmt --check &&
      cargo clippy --all-targets -- -D warnings &&
      cargo ndk -t arm64-v8a clippy -- -D warnings && cargo test'

Rust comes from `rustup` there. `RUSTUP_HOME` and `CARGO_HOME` can point somewhere temporary to keep it
out of your home folder. Trying the app without a phone is in [android-testing.md](android-testing.md).

    nix develop .#android -c sh -c 'cd android && gradle assembleRelease'   # debug key
    build-aux/release-android.sh --build                                    # release key
    build-aux/release-android.sh                                            # and publish

### Releasing

1. Raise `appVersion`, build with `--build`, and test that file.
2. Check what's about to be pushed for private data: `nix run nixpkgs#gitleaks -- git --staged .`, and
   look for real addresses and paths under `/home`. The repository is public.
3. Commit, push `main`, then run the script without `--build`. It makes the GitHub release that
   Obtainium installs from.
4. Builds are reproducible, so the published file's `sha256sum` should equal the tested one's.

The desktop app has no releases yet: it's installed from the flake, so pushing `main` is enough.

Raise `appVersion` in `android/app/build.gradle.kts` for each release. The release key is in
`~/.local/share/satchel-signing/`, outside the repository. **Losing it means installed apps can't be
updated**, so keep a backup.

`rustls-platform-verifier` in `build.gradle.kts` must match `rustls-platform-verifier-android` in
`ffi/Cargo.lock`. It refuses certificates from public authorities that name no revocation list, so
a test server's authority has to be added as a private one.
