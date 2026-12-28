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

The HTML privacy test needs a display. Run it in headless weston, as above:

    WAYLAND_DISPLAY=satchel-test cargo test -p satchel -- --ignored

## Demo mail

    cargo run -p satchel-core --example demo -- /tmp/demo 10000
    SATCHEL_DATA=/tmp/demo SATCHEL_OPEN=0 satchel

`SATCHEL_DATA` keeps everything in that folder and never uses the network or keyring.
`SATCHEL_OPEN=2` opens the third conversation.

## Where data lives

- `~/.config/satchel/`: accounts and the Google client file, readable only by you
- `~/.local/share/satchel/mail.db`: downloaded mail
- the desktop keyring: passwords and Google sign-ins
