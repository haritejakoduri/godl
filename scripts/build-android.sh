#!/usr/bin/env bash
# Builds the Android app, dist/godl-<version>-android.apk, for the ABIs in
# ABIS (default: arm64-v8a, which is every phone of the last years; x86_64
# is for emulators and Chromebooks). Runs on Android 8 and later.
#
# The app is android/, a window and a service around the Rust library. It's
# small enough to be built with the SDK's own tools, without Gradle.
#
# Needs a JDK, zip, what android-parts.sh names and:
#   ANDROID_HOME      an SDK with a platform and build-tools, 36 or later
#   ANDROID_NDK_HOME  the NDK, 28 or later
#
# Android only updates an app from one signed with the same key, so releases
# must all use one:
#   ANDROID_KEYSTORE, ANDROID_KEYSTORE_PASSWORD (its one key has the same)
# Without it the app is signed with a throwaway key and named -debug.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

newest() { ls -d "$1"/* 2>/dev/null | sort -V | tail -n1; }

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
NDK="${ANDROID_NDK_HOME:-${ANDROID_NDK_LATEST_HOME:-}}"
BIN="$NDK/toolchains/llvm/prebuilt/$(uname -s | tr '[:upper:]' '[:lower:]')-x86_64/bin"
PLATFORM="${ANDROID_PLATFORM:-$(newest "$SDK/platforms")}/android.jar"
TOOLS="${ANDROID_BUILD_TOOLS:-$(newest "$SDK/build-tools")}"
[ -d "$BIN" ] || { echo "error: no Android NDK (set ANDROID_NDK_HOME to where it is)" >&2; exit 1; }
[ -f "$PLATFORM" ] && [ -d "$TOOLS" ] || { echo "error: no Android SDK with a platform and build-tools (set ANDROID_HOME)" >&2; exit 1; }
need javac "install a JDK"
need zip "install zip"

MIN_SDK=26
TARGET_SDK=35
WORK="$PWD/target/android"
rm -rf "$WORK/apk"
mkdir -p "$WORK/apk" dist

for abi in ${ABIS:-arm64-v8a}; do
	case "$abi" in
	arm64-v8a) target=aarch64-linux-android ;;
	x86_64) target=x86_64-linux-android ;;
	*) echo "error: unknown ABI $abi" >&2; exit 1 ;;
	esac
	echo "Building the library for $abi..."
	rustup target add "$target" >/dev/null 2>&1 || true
	env=${target//-/_}
	export "CC_$env=$BIN/$target$MIN_SDK-clang" "CXX_$env=$BIN/$target$MIN_SDK-clang++" "AR_$env=$BIN/llvm-ar"
	export "CARGO_TARGET_$(echo "$env" | tr '[:lower:]' '[:upper:]')_LINKER=$BIN/$target$MIN_SDK-clang"
	ANDROID_NDK_HOME="$NDK" ANDROID_NDK_ROOT="$NDK" cargo rustc --release --locked --lib --crate-type cdylib --target "$target"
	mkdir -p "$WORK/apk/lib/$abi"
	"$BIN/llvm-strip" -o "$WORK/apk/lib/$abi/libgodl.so" "target/$target/release/libgodl.so"
	echo "Building what video sites need for $abi..."
	scripts/android-parts.sh "$abi" "$BIN" "$MIN_SDK"
	cp "$WORK/parts/$abi/lib/"*.so "$WORK/apk/lib/$abi/"
	cp -r "$WORK/parts/$abi/assets" "$WORK/apk/"
done

echo "Building the app..."
cd "$WORK/apk"
SRC="$OLDPWD/android"
mkdir classes
IFS=. read -r a b c <<<"$VERSION"
"$TOOLS/aapt2" compile --dir "$SRC/res" -o res.zip
"$TOOLS/aapt2" link -I "$PLATFORM" --manifest "$SRC/AndroidManifest.xml" --java gen -o app.apk \
	--min-sdk-version $MIN_SDK --target-sdk-version $TARGET_SDK \
	--version-name "$VERSION" --version-code $((a * 10000 + b * 100 + c)) res.zip
find "$SRC/java" gen -name '*.java' >sources
javac -nowarn -Xlint:-options --release 11 -cp "$PLATFORM" -d classes @sources
"$TOOLS/d8" --release --min-api $MIN_SDK --lib "$PLATFORM" --output . $(find classes -name '*.class')
zip -q app.apk classes.dex
zip -qr app.apk lib assets
"$TOOLS/zipalign" -P 16 -f 4 app.apk aligned.apk

if [ -n "${ANDROID_KEYSTORE:-}" ]; then
	OUT="godl-${VERSION}-android.apk"
	pass="${ANDROID_KEYSTORE_PASSWORD:?the password of ANDROID_KEYSTORE}"
else
	OUT="godl-${VERSION}-android-debug.apk"
	ANDROID_KEYSTORE="$WORK/debug.keystore" pass=android
	[ -f "$ANDROID_KEYSTORE" ] || keytool -genkeypair -keystore "$ANDROID_KEYSTORE" -storepass "$pass" -alias debug \
		-keyalg RSA -keysize 2048 -validity 10000 -dname "CN=godl debug" >/dev/null 2>&1
fi
PASS="$pass" "$TOOLS/apksigner" sign --ks "$ANDROID_KEYSTORE" --ks-pass env:PASS --min-sdk-version $MIN_SDK --out "$OUT" aligned.apk
cd "$OLDPWD"
mv "$WORK/apk/$OUT" "dist/$OUT"

echo
echo "Android app:"
summary "*android*"
