#!/usr/bin/env bash
# Builds every release artifact that Linux can produce, into dist/: static
# binaries for each Linux architecture, one for Windows on ARM, the Windows
# installer (which carries the x86-64 build, so that isn't published bare),
# and the .deb and .rpm packages.
#
# macOS is not among them: linking there takes Apple's SDK, so
# build-darwin.sh does that on a Mac.
#
# The names matter: src/selfupdate.rs looks for them, and a test there reads
# this file.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

echo "Building godl $VERSION (Linux + Windows-on-ARM binaries, Windows installer, .deb, .rpm)..."
mkdir -p dist

# target, binary, suffix
raw() {
	echo
	echo "-> dist/godl-${VERSION}-$3"
	cross "$1" --bin godl
	cp "target/$1/release/$2" "dist/godl-${VERSION}-$3"
}

raw x86_64-unknown-linux-musl godl linux-amd64
raw aarch64-unknown-linux-musl godl linux-arm64
# v7 with hardware floats is what Raspberry Pi OS and Debian's armhf mean.
raw armv7-unknown-linux-musleabihf godl linux-armv7
# The installer would run there too, but emulated and slower.
raw aarch64-pc-windows-gnullvm godl.exe windows-arm64.exe

echo
scripts/build-windows-installer.sh
echo
scripts/build-deb.sh amd64
echo
scripts/build-deb.sh arm64
echo
scripts/build-rpm.sh x86_64
echo
scripts/build-rpm.sh aarch64

echo
echo "All godl $VERSION artifacts:"
summary "*"
