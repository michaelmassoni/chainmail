#!/bin/sh
# Runs the tests that need a display, off-screen. Run inside `nix develop`.
# With a folder as argument, also saves screenshots of invented mail there.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
cargo test -q -p satchel --no-run
cargo build -q -p satchel

tmp=$(mktemp -d)
weston=
trap '[ -z "$weston" ] || kill "$weston"; rm -rf "$tmp"' EXIT
# Everything here is separate from the real desktop's settings, apps and open files.
export XDG_RUNTIME_DIR="$tmp/run" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME/applications"
export WAYLAND_DISPLAY=satchel-test GDK_BACKEND=wayland GTK_A11Y=none
# Without this, portals on the real session bus would open test files on the real desktop.
export DBUS_SESSION_BUS_ADDRESS=disabled: GDK_DEBUG=no-portals ADW_DEBUG_COLOR_SCHEME=prefer-dark

# A pretend PDF viewer that copies what it was asked to open.
export SATCHEL_TEST_OPENED="$tmp/opened"
printf '#!/bin/sh\ncat "$1" > "%s"\n' "$SATCHEL_TEST_OPENED" > "$tmp/viewer"
chmod +x "$tmp/viewer"
cat > "$XDG_DATA_HOME/applications/viewer.desktop" <<END
[Desktop Entry]
Type=Application
Name=Test Viewer
Exec=$tmp/viewer %f
MimeType=application/pdf;application/x-desktop;
END
printf '[Default Applications]\napplication/pdf=viewer.desktop\napplication/x-desktop=viewer.desktop\n' \
  > "$XDG_CONFIG_HOME/mimeapps.list"

weston --backend=headless --renderer=gl --socket=satchel-test --width=1400 --height=900 \
  --idle-time=0 > "$tmp/weston.log" 2>&1 &
weston=$!
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/satchel-test" ] && break; sleep 0.1; done

shots() {
  cargo run -q -p satchel-core --example demo -- "$tmp/demo" 60
  shot() { # name, size, conversation, extra setting
    env SATCHEL_DATA="$tmp/demo" SATCHEL_SIZE="$2" SATCHEL_OPEN="$3" "${4:-A=}" \
      SATCHEL_SCREENSHOT="$1.png" timeout 30 "$CARGO_TARGET_DIR/debug/satchel" 2>&1 | grep -E 'failed|CRITICAL|panicked' || true
  }
  shot "$1/thread" 1100x760 0
  shot "$1/html" 1100x760 2
  shot "$1/narrow" 420x720 9999
  shot "$1/not-found" 1100x760 9999 SATCHEL_SHOW=not-found
  shot "$1/new-folder" 1100x760 9999 SATCHEL_SHOW=new-folder
  shot "$1/move" 1100x760 0 SATCHEL_SHOW=move
  printf '["ann@example.org\\u001fPersonal","ann.example@gmail.com"]' > "$tmp/demo/data/collapsed.json"
  shot "$1/attachment" 1100x760 1
}
cargo build -q -p satchel-core --example demo
if [ $# -gt 0 ]; then shots "$(realpath "$1")" & shots=$!; else shots=; fi
cargo run -q -p satchel-core --example demo -- "$tmp/test" 20
status=0
SATCHEL_DATA="$tmp/test" cargo test -p satchel -- --include-ignored > "$tmp/tests.log" 2>&1 || status=$?
cat "$tmp/tests.log"
# WebKitGTK 2.54 sometimes aborts while the test program exits, after every test has passed. The
# app avoids this (see `leave` in main.rs) but the test runner can't. Anything else is a failure.
if [ "$status" -ne 0 ]; then
  grep -q '^test result: ok\.' "$tmp/tests.log" && grep -q 'signal: 6' "$tmp/tests.log" || exit "$status"
  echo "note: WebKit aborted on exit, after all tests passed"
fi
[ -z "$shots" ] || wait "$shots"
