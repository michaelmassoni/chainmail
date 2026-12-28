# Development

Run everything inside the dev shell: `nix develop -c cargo ...`.

| Part | What it is |
|---|---|
| `core/` | `satchel-core`: sign-in, IMAP, SMTP, keyring. No GTK |
| `cli/` | `satchel-probe`: checks a real Google account, read-only |
| `desktop/` | `satchel`: the GTK app |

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
