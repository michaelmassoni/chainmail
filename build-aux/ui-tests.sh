#!/bin/sh
# Runs the tests that need a display, off-screen. Run inside `nix develop`.
# With a folder as argument, also saves screenshots of invented mail there. ONLY=name runs just the
# tests with that in their name.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
cargo test -q -p chainmail --no-run
cargo build -q -p chainmail

tmp=$(mktemp -d)
displays=
trap 'for d in $displays; do kill "$d" || true; done; rm -rf "$tmp"' EXIT
# Everything here is separate from the real desktop's settings, apps and open files.
export XDG_RUNTIME_DIR="$tmp/run" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME/applications"
# The app's own icon, as if installed.
export XDG_DATA_DIRS="$PWD/desktop/data:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export GDK_BACKEND=wayland GTK_A11Y=none
# Without this, portals on the real session bus would open test files on the real desktop.
export DBUS_SESSION_BUS_ADDRESS=disabled: GDK_DEBUG=no-portals ADW_DEBUG_COLOR_SCHEME=prefer-dark

# A pretend PDF viewer that copies what it was asked to open.
export CHAINMAIL_TEST_OPENED="$tmp/opened"
printf '#!/bin/sh\ncat "$1" > "%s"\n' "$CHAINMAIL_TEST_OPENED" > "$tmp/viewer"
chmod +x "$tmp/viewer"
cat > "$XDG_DATA_HOME/applications/viewer.desktop" <<END
[Desktop Entry]
Type=Application
Name=Test Viewer
Exec=$tmp/viewer %f
MimeType=application/pdf;application/x-desktop;
END
# Chainmail itself, as if installed.
sed "s|^Exec=.*|Exec=$tmp/viewer %u|" desktop/data/io.github.michaelmassoni.Chainmail.desktop \
  > "$XDG_DATA_HOME/applications/io.github.michaelmassoni.Chainmail.desktop"
printf '[Default Applications]\napplication/pdf=viewer.desktop\napplication/x-desktop=viewer.desktop\n' \
  > "$XDG_CONFIG_HOME/mimeapps.list"

# Each set of windows gets a display of its own: covered windows aren't drawn.
for name in test one two three; do
  weston --backend=headless --renderer=gl --socket="$name" --width=1400 --height=900 \
    --idle-time=0 > "$tmp/weston-$name.log" 2>&1 &
  displays="$displays $!"
done
for name in test one two three; do
  for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/$name" ] && break; sleep 0.1; done
done

shot() { # name, size, conversation, extra setting, mail link
  env CHAINMAIL_DATA="$tmp/$WAYLAND_DISPLAY" CHAINMAIL_SIZE="$2" CHAINMAIL_OPEN="$3" "${4:-A=}" \
    CHAINMAIL_SCREENSHOT="$out/$1.png" timeout 30 "$CARGO_TARGET_DIR/debug/chainmail" ${5:+"$5"} 2>&1 \
    | grep -E 'failed$|panicked' || true
}
shots() { # which display; in each, shots that change what others show come last
  export WAYLAND_DISPLAY="$1"
  cargo run -q -p chainmail-core --example demo -- "$tmp/$1" 60
  case "$1" in
    one)
      shot thread 1100x760 0
      shot move 1100x760 0 CHAINMAIL_SHOW=move
      shot menu 1100x760 0 CHAINMAIL_SHOW=menu
      shot sender 1100x760 0 CHAINMAIL_SHOW=sender
      shot select 1100x760 9999 CHAINMAIL_SHOW=select
      shot shortcuts 1100x760 9999 CHAINMAIL_SHOW=shortcuts
      shot about 1100x760 9999 CHAINMAIL_SHOW=about
      shot not-found 1100x760 9999 CHAINMAIL_SHOW=not-found
      shot reply 1100x760 0 CHAINMAIL_SHOW=reply
      shot mail-link 1100x760 9999 A= "mailto:bob@example.com?subject=Hello%20there"
      ;;
    two)
      shot html 1100x760 2
      shot trust 1100x760 2 CHAINMAIL_SHOW=trust
      shot new-folder 1100x760 9999 CHAINMAIL_SHOW=new-folder
      shot rename 1100x760 9999 CHAINMAIL_SHOW=rename
      shot move-folder 1100x760 9999 CHAINMAIL_SHOW=move-folder
      printf '["ann@example.org\\u001fPersonal","ann.example@gmail.com"]' \
        > "$tmp/two/data/collapsed.json"
      shot attachment 1100x760 1
      shot search 1100x760 9999 CHAINMAIL_SHOW=search
      shot search-folder 1100x760 9999 CHAINMAIL_SHOW=search-folder
      shot spam 1100x760 0 CHAINMAIL_SHOW=spam
      shot reply-html 1100x760 2 CHAINMAIL_SHOW=reply
      ;;
    three)
      shot narrow 420x720 9999
      shot select-narrow 420x720 9999 CHAINMAIL_SHOW=select
      shot closing 1100x760 9999 CHAINMAIL_SHOW=closing
      shot preferences 1100x760 9999 CHAINMAIL_SHOW=preferences
      shot accounts 1100x760 9999 CHAINMAIL_SHOW=accounts
      shot suggest 1100x760 9999 CHAINMAIL_SHOW=suggest
      shot forward 1100x760 1 CHAINMAIL_SHOW=forward
      shot forward-html 1100x760 2 CHAINMAIL_SHOW=forward
      shot combined 1100x760 9999 CHAINMAIL_SHOW=combined
      ;;
  esac
}
cargo build -q -p chainmail-core --example demo
lanes=
if [ $# -gt 0 ]; then
  out=$(realpath "$1")
  for name in one two three; do
    shots "$name" &
    lanes="$lanes $!"
  done
fi
export WAYLAND_DISPLAY=test
cargo run -q -p chainmail-core --example demo -- "$tmp/test" 20
status=0
CHAINMAIL_DATA="$tmp/test" cargo test -p chainmail -- --include-ignored ${ONLY:-} > "$tmp/tests.log" 2>&1 || status=$?
for lane in $lanes; do wait "$lane"; done
cat "$tmp/tests.log"
# WebKitGTK 2.54 sometimes aborts while the test program exits, after every test has passed. The
# app avoids this (see `leave` in main.rs) but the test runner can't. Anything else is a failure.
if [ "$status" -ne 0 ]; then
  grep -q '^test result: ok\.' "$tmp/tests.log" && grep -q 'signal: 6' "$tmp/tests.log" || exit "$status"
  echo "note: WebKit aborted on exit, after all tests passed"
fi
