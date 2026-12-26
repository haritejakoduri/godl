#!/usr/bin/env bash
# Builds an .rpm package, which installs godl for everyone as /usr/bin/godl.
# Takes an RPM architecture: x86_64 (the default) or aarch64. rpmbuild only
# labels and packs the result, so it needn't be this machine's.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

RPM_ARCH="${1:-x86_64}"
case "$RPM_ARCH" in
x86_64 | aarch64) TARGET="$RPM_ARCH-unknown-linux-musl" ;;
*)
	echo "error: unknown RPM architecture $RPM_ARCH (want x86_64 or aarch64)" >&2
	exit 1
	;;
esac
need rpmbuild "Fedora/RHEL: sudo dnf install rpm-build; Debian/Ubuntu: sudo apt install rpm"
case "$VERSION" in
*-*)
	echo "error: version $VERSION contains a hyphen, which isn't valid in an RPM Version field" >&2
	exit 1
	;;
esac

echo "Building godl $VERSION for RPM $RPM_ARCH..."
cross "$TARGET" --bin godl

TOPDIR="$(mktemp -d)"
trap 'rm -rf "$TOPDIR"' EXIT
mkdir -p "$TOPDIR"/{BUILD,RPMS,SOURCES,SPECS,SRPMS,BUILDROOT}
cp "target/$TARGET/release/godl" LICENSE packaging/desktop/godl.desktop \
	src/icons/app*.png src/icons/godl.svg "$TOPDIR/SOURCES/"

rpmbuild --define "_topdir $TOPDIR" \
	--define "_version $VERSION" \
	--target "$RPM_ARCH" \
	-bb packaging/rpm/godl.spec

BUILT_RPM="$(find "$TOPDIR/RPMS" -name '*.rpm' -print -quit)"
if [ -z "$BUILT_RPM" ]; then
	echo "error: rpmbuild didn't produce an .rpm" >&2
	exit 1
fi
mkdir -p dist
OUT="dist/godl-${VERSION}-1.${RPM_ARCH}.rpm"
cp "$BUILT_RPM" "$OUT"

echo
echo "Built $OUT ($(du -h "$OUT" | cut -f1))"
