#!/usr/bin/env bash
# Builds dist/godl-setup-<version>.exe, a one-click installer with godl.exe
# inside: first that, then the installer around it (see installer/).
#
# Its workings can be tried on a Windows machine, without changing anything
# there, with: godl-setup-<version>.exe -selftest
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

TARGET=x86_64-pc-windows-gnu
echo "1/2 Building godl.exe ($VERSION)..."
cross "$TARGET" --bin godl

OUT="dist/godl-setup-${VERSION}.exe"
echo "2/2 Building $OUT..."
GODL_PAYLOAD="$PWD/target/$TARGET/release/godl.exe" cross "$TARGET" --bin godl-setup --features installer
mkdir -p dist
cp "target/$TARGET/release/godl-setup.exe" "$OUT"

echo
echo "Built $OUT ($(du -h "$OUT" | cut -f1))"
