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
