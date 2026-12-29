#!/usr/bin/env bash
# Tries the app in a simulator, after "ios/build.sh simulator": that it
# starts and shows its page, downloads a file into its folder, and is still
# there after a while in the background. Pictures and logs go to
# dist/ios-test.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

ID=io.github.haritejakoduri.godl
app=target/ios/simulator/godl.app
out="$PWD/dist/ios-test"
PORT=18765
[ -d "$app" ] || { echo "error: $app isn't there (ios/build.sh simulator)" >&2; exit 1; }
rm -rf "$out"
mkdir -p "$out"
work="$(mktemp -d)"
server='' device='' box=''

finish() {
	local how=$?
	set +e
	[ -n "$server" ] && kill "$server" 2>/dev/null
	if [ -n "$device" ]; then
		xcrun simctl io "$device" screenshot "$out/last.png" >/dev/null 2>&1
		if [ -n "$box" ]; then
			cp "$box/tmp/test.txt" "$out/" 2>/dev/null
			find "$box/Library/Application Support/godl" -name '*.log' -exec cp {} "$out/" \; 2>/dev/null
			(cd "$box" && find . -not -path './Library/WebKit/*' -not -path './Library/Caches/*') >"$out/files.txt" 2>/dev/null
		fi
		xcrun simctl spawn "$device" log show --last 15m --style compact --predicate 'process == "godl"' >"$out/system.log" 2>/dev/null
	fi
	cp "$HOME"/Library/Logs/DiagnosticReports/godl*.ips "$out/" 2>/dev/null
	if [ $how -ne 0 ]; then
		for f in "$out"/test.txt "$out"/files.txt "$out"/*.log "$out"/*.ips; do
			[ -f "$f" ] && { echo; echo "== $(basename "$f")"; tail -n 60 "$f"; }
		done
		echo
		echo "FAILED"
	fi
	# Only the one this made.
	[ -n "$device" ] && xcrun simctl delete "$device" >/dev/null 2>&1
	rm -rf "$work"
	exit $how
}
trap finish EXIT

fail() {
	echo "error: $*" >&2
	exit 1
}

# said WORD SECONDS waits until the app has written that down.
said() {
	local n=0
	until grep -q "^$1" "$box/tmp/test.txt" 2>/dev/null; do
		if grep -q '^failed' "$box/tmp/test.txt" 2>/dev/null; then
			fail "the app says: $(grep '^failed' "$box/tmp/test.txt" | head -n1)"
		fi
		n=$((n + 1))
		[ $n -le "$2" ] || fail "waited $2 s for \"$1\""
		sleep 1
	done
	echo "ok: $1"
}

picture() {
	xcrun simctl io "$device" screenshot "$out/$1.png" >/dev/null 2>&1 || fail "no screenshot"
}

echo "-> a file to download"
mkdir "$work/www"
head -c 3000000 /dev/urandom >"$work/www/godl-test.bin"
python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$work/www" >"$out/server.txt" 2>&1 &
server=$!

echo "-> a simulator"
# The newest iOS there is, and an iPhone that it runs on.
picked="$(xcrun simctl list -j | python3 -c '
import json, sys
all = json.load(sys.stdin)
runs = [r for r in all["runtimes"] if r.get("isAvailable") and "iOS" in r["identifier"]]
runs.sort(key=lambda r: [int(n) for n in r["version"].split(".")])
run = runs[-1]
phones = [t["identifier"] for t in run.get("supportedDeviceTypes") or all["devicetypes"] if t["name"].startswith("iPhone")]
print(run["identifier"], phones[-1])')" || fail "no iOS simulator here"
runtime="${picked% *}" phone="${picked#* }"
echo "   $phone, $runtime"
device="$(xcrun simctl create godl-test "$phone" "$runtime")"
xcrun simctl bootstatus "$device" -b >/dev/null
xcrun simctl ui "$device" appearance light

echo "-> the app"
xcrun simctl install "$device" "$app"
box="$(xcrun simctl get_app_container "$device" "$ID" data)"
xcrun simctl launch "$device" "$ID" --test "http://127.0.0.1:$PORT/godl-test.bin"
said loaded 180
sleep 3
picture day
xcrun simctl ui "$device" appearance dark
sleep 4
picture night
xcrun simctl ui "$device" appearance light

said asked 60
n=0
until found="$(find "$box/Documents" -name godl-test.bin -print 2>/dev/null)" && [ -n "$found" ] && cmp -s "$found" "$work/www/godl-test.bin"; do
	n=$((n + 1))
	[ $n -le 60 ] || fail "the file isn't in Documents, or isn't what was sent"
	sleep 1
done
echo "ok: downloaded"
sleep 2
picture downloaded

echo "-> left for a while, and opened again"
xcrun simctl launch "$device" com.apple.Preferences >/dev/null
sleep 45
xcrun simctl launch "$device" "$ID" >/dev/null
said awake 60
sleep 2
picture again
echo
echo "It works. Pictures are in dist/ios-test."
