#!/usr/bin/env bash
# Builds godl for Android into dist/, as a development build: not released,
# not supported, and never run on a phone. A bare Android executable has no
# shell to start it from; it's here so that whoever puts godl in an app finds
# that it still compiles. (Termux isn't that: it runs the linux-arm64 binary.)
#
# The tray, autostart and application menu are left out of it by themselves,
# Android not being Linux to Rust.
#
# Needs the NDK, whose place ANDROID_NDK_HOME says. Only arm64, the
# architecture that counts.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

NDK="${ANDROID_NDK_HOME:-${ANDROID_NDK_LATEST_HOME:-}}"
BIN="$NDK/toolchains/llvm/prebuilt/$(uname -s | tr '[:upper:]' '[:lower:]')-x86_64/bin"
if [ ! -d "$BIN" ]; then
	echo "error: no Android NDK (set ANDROID_NDK_HOME to where it is)" >&2
	exit 1
fi

TARGET=aarch64-linux-android
OUT="dist/godl-${VERSION}-android-arm64-dev"
echo "Building $OUT (development build)..."
rustup target add "$TARGET"
export ANDROID_NDK_HOME="$NDK" ANDROID_NDK_ROOT="$NDK"
# The number is the oldest Android it runs on: 24 is Android 7.
export CC_aarch64_linux_android="$BIN/aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="$BIN/aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="$BIN/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
cargo build --release --locked --bin godl --target "$TARGET"
mkdir -p dist
cp "target/$TARGET/release/godl" "$OUT"

echo
echo "Android artifacts (development builds — unreleased, untested on a device):"
summary "*android*"
