#!/usr/bin/env bash
# Builds the iPhone app into dist/. On a Mac with Xcode, whose compiler does
# it without a project: it's a few files of Swift around the Rust library.
#
#   ios/build.sh             dist/godl-<version>-ios.ipa, not signed: whoever
#                            puts it on an iPhone does that, see README.md
#   ios/build.sh simulator   target/ios/simulator/godl.app
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../scripts/lib.sh"

if [ "$(uname -s)" != "Darwin" ]; then
	echo "error: run this on macOS — building for iPhone needs Xcode" >&2
	exit 1
fi

case "${1:-}" in
"") kind=iphone sdk=iphoneos platform=iPhoneOS rust=aarch64-apple-ios suffix='' ;;
simulator) kind=simulator sdk=iphonesimulator platform=iPhoneSimulator rust=aarch64-apple-ios-sim suffix=-simulator ;;
*)
	echo "usage: ios/build.sh [simulator]" >&2
	exit 1
	;;
esac

# As in Info.plist.
MIN=16.0
out="target/ios/$kind"
app="$out/godl.app"
SDK="$(xcrun --sdk "$sdk" --show-sdk-path)"
SDK_VERSION="$(xcrun --sdk "$sdk" --show-sdk-version)"
echo "Building godl $VERSION for iOS ($kind) with SDK $SDK_VERSION..."

# Parts of it are built for this Mac, so there's no saying what SDK it's for.
unset SDKROOT
IPHONEOS_DEPLOYMENT_TARGET="$MIN" cargo rustc --release --locked --lib --crate-type staticlib --target "$rust" -- --print native-static-libs

rm -rf "$app"
mkdir -p "$app" dist

echo "-> icon and colours"
xcrun actool --compile "$app" --platform "$sdk" --minimum-deployment-target "$MIN" --target-device iphone --target-device ipad \
	--app-icon AppIcon --output-partial-info-plist "$out/assets.plist" --errors --warnings ios/App/Assets.xcassets

echo "-> Info.plist"
cp ios/App/Info.plist "$app/Info.plist"
/usr/libexec/PlistBuddy \
	-c "Merge $out/assets.plist" \
	-c "Add :CFBundleShortVersionString string $VERSION" \
	-c "Add :CFBundleVersion string $VERSION" \
	-c "Add :CFBundleSupportedPlatforms array" \
	-c "Add :CFBundleSupportedPlatforms:0 string $platform" \
	-c "Add :DTPlatformName string $sdk" \
	-c "Add :DTPlatformVersion string $SDK_VERSION" \
	"$app/Info.plist"
plutil -convert binary1 "$app/Info.plist"
plutil -lint "$app/Info.plist"
printf 'APPL????' >"$app/PkgInfo"

echo "-> Swift"
xcrun --sdk "$sdk" swiftc -sdk "$SDK" -target "arm64-apple-ios$MIN$suffix" \
	-swift-version 5 -O -whole-module-optimization -parse-as-library \
	-module-name godl -import-objc-header ios/godl.h \
	ios/App/*.swift \
	"target/$rust/release/libgodl.a" \
	-framework Security -framework CoreFoundation -liconv \
	-Xlinker -dead_strip \
	-o "$app/godl"

if [ "$kind" = simulator ]; then
	codesign --force --sign - "$app"
	echo
	echo "$app"
	exit
fi

xcrun strip -x "$app/godl"
# What the linker may have put there is worth nothing on an iPhone.
codesign --remove-signature "$app/godl" 2>/dev/null || true

rm -rf "$out/Payload"
mkdir "$out/Payload"
cp -R "$app" "$out/Payload/"
ipa="$PWD/dist/godl-${VERSION}-ios.ipa"
rm -f "$ipa"
(cd "$out" && zip -qry -X "$ipa" Payload)
rm -rf "$out/Payload"

echo
echo "iOS artifacts:"
summary "*-ios.ipa"
