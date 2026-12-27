#!/usr/bin/env bash
# Signs what build-android.sh built with the key that all releases share, as
# dist/godl-<version>-android.apk.
#
# Needs ANDROID_HOME, an SDK with build-tools, and:
#   ANDROID_KEY  the keystore's password, a colon, and the keystore in base64
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
android_sdk

key="$(tr -d '[:space:]' <<<"${ANDROID_KEY:?the key to sign with}")"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
OUT="dist/godl-$VERSION-android.apk" IN="dist/godl-$VERSION-android-debug.apk"
base64 -d <<<"${key#*:}" >"$dir/keystore" &&
	PASS="${key%%:*}" "$TOOLS/apksigner" sign --ks "$dir/keystore" --ks-pass env:PASS --min-sdk-version 26 --v4-signing-enabled false --out "$OUT" "$IN" ||
	{ echo "error: ANDROID_KEY isn't a whole key; copy it again" >&2; exit 1; }
rm "$IN"
"$TOOLS/apksigner" verify --print-certs "$OUT" | grep SHA-256
summary "*android*"
