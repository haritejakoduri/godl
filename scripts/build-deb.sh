#!/usr/bin/env bash
# Builds a .deb package, which installs godl for everyone as /usr/bin/godl.
# Takes a Debian architecture: amd64 (the default), arm64 or armhf.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

DEB_ARCH="${1:-amd64}"
case "$DEB_ARCH" in
amd64) TARGET=x86_64-unknown-linux-musl ;;
arm64) TARGET=aarch64-unknown-linux-musl ;;
armhf) TARGET=armv7-unknown-linux-musleabihf ;;
*)
	echo "error: unknown Debian architecture $DEB_ARCH (want amd64, arm64 or armhf)" >&2
	exit 1
	;;
esac
for tool in dpkg-deb fakeroot; do
	need "$tool" "Debian/Ubuntu: sudo apt install dpkg-dev fakeroot"
done

echo "Building godl $VERSION for Debian $DEB_ARCH..."
cross "$TARGET" --bin godl

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
chmod 0755 "$STAGE" # this is the package's root, and mktemp makes it private

install -Dm755 "target/$TARGET/release/godl" "$STAGE/usr/bin/godl"
for script in postinst prerm postrm; do
	install -Dm755 "packaging/debian/$script" "$STAGE/DEBIAN/$script"
done

# The application menu's entry and icons, as files of the package, so dpkg
# removes them again.
install -Dm644 packaging/desktop/godl.desktop "$STAGE/usr/share/applications/godl.desktop"
for png in src/icons/app*.png; do
	size="${png##*/app}"
	size="${size%.png}"
	install -Dm644 "$png" "$STAGE/usr/share/icons/hicolor/${size}x${size}/apps/godl.png"
done
install -Dm644 src/icons/godl.svg "$STAGE/usr/share/icons/hicolor/scalable/apps/godl.svg"

SIZE_KB="$(du -ks "$STAGE/usr" | cut -f1)"
cat >"$STAGE/DEBIAN/control" <<EOF
Package: godl
Version: $VERSION
Section: utils
Priority: optional
Architecture: $DEB_ARCH
Maintainer: godl <noreply@localhost>
Installed-Size: $SIZE_KB
Description: Terminal download manager for HTTP(S), BitTorrent, and yt-dlp
 godl downloads direct HTTP(S) links, torrents, and yt-dlp-supported
 social/media links through a background daemon, with a live TUI
 dashboard (godl status) and scriptable pause/resume/retry/cancel/list
 commands. Single static binary.
EOF

mkdir -p dist
OUT="dist/godl_${VERSION}_${DEB_ARCH}.deb"
fakeroot dpkg-deb --build --root-owner-group "$STAGE" "$OUT"

echo
echo "Built $OUT ($(du -h "$OUT" | cut -f1))"
