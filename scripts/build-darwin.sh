#!/usr/bin/env bash
# Builds the macOS release binaries into dist/. On a Mac, because linking
# takes Apple's SDK, which the Xcode command line tools have.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

if [ "$(uname -s)" != "Darwin" ]; then
	echo "error: run this on macOS — linking for it needs Apple's SDK" >&2
	exit 1
fi

echo "Building godl $VERSION for macOS..."
mkdir -p dist

# The oldest macOS Rust supports, not whatever this machine runs, and the
# same for the C parts.
for arch in arm64 amd64; do
	case "$arch" in
	arm64) target=aarch64-apple-darwin min=11.0 ;;
	amd64) target=x86_64-apple-darwin min=10.13 ;;
	esac
	out="dist/godl-${VERSION}-darwin-${arch}"
	echo
	echo "-> $out"
	rustup target add "$target"
	MACOSX_DEPLOYMENT_TARGET="$min" cargo build --release --locked --bin godl --target "$target"
	cp "target/$target/release/godl" "$out"
done

echo
echo "macOS artifacts:"
summary "*darwin*"
