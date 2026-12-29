#!/bin/sh
# Builds the signed Android app and publishes it as a GitHub release, which Obtainium installs from.
# The version is appVersion in android/app/build.gradle.kts. Run it on a pushed, clean main.
# With --build, only builds and signs.
set -eu
cd "$(dirname "$0")/.."
keys="${CHAINMAIL_KEYS:-$HOME/.local/share/satchel-signing}"
version=$(sed -n 's/^val appVersion = "\(.*\)"/\1/p' android/app/build.gradle.kts)
apk="android/app/build/chainmail-android-$version.apk"

if [ "${1:-}" != --build ]; then
  [ -z "$(git status --porcelain)" ] || { echo "commit first" >&2; exit 1; }
  git fetch -q origin
  [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || { echo "push first" >&2; exit 1; }
fi

export CHAINMAIL_KEYSTORE="$keys/satchel-release.jks"
CHAINMAIL_KEYSTORE_PASSWORD=$(cat "$keys/password.txt")
export CHAINMAIL_KEYSTORE_PASSWORD
nix develop .#android -c sh -c 'cd android && gradle --no-daemon assembleRelease'
cp android/app/build/outputs/apk/release/app-release.apk "$apk"
# A debug-signed app couldn't be updated later.
nix develop .#android -c sh -c \
  '"$(ls -d "$ANDROID_HOME"/build-tools/* | tail -1)/apksigner" verify --print-certs "$1"' sh "$apk" \
  | grep -q 'DN: CN=Satchel$' || { echo "not signed with the release key" >&2; exit 1; }
echo "$apk"
[ "${1:-}" != --build ] || exit 0

gh release create "android-v$version" "$apk" --target "$(git rev-parse HEAD)" \
  --title "Chainmail Android $version" --generate-notes
