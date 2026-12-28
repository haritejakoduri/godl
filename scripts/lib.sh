# Shared by the build scripts, which source it. Leaves them in the
# repository's root with VERSION set.
#
# Everything but macOS cross-compiles from one Linux machine. Rust does its
# part by itself, but sqlite and the TLS library are C, so each target needs
# a C compiler and linker too. Zig is one for all of them, and cargo-zigbuild
# puts it where cargo looks:
#
#   pip install -r scripts/requirements.txt

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# The version comes from Cargo.toml, for every artifact.
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)"
if [ -z "$VERSION" ]; then
	echo "error: couldn't read the version from Cargo.toml" >&2
	exit 1
fi

# need TOOL HINT
need() {
	if ! command -v "$1" >/dev/null 2>&1; then
		echo "error: $1 not found ($2)" >&2
		exit 1
	fi
}

# cross TARGET [CARGO ARGS...] builds for a Rust target, with its output in
# target/TARGET/release.
#
# The Linux ones are musl targets: a single static file that runs on any
# distribution, and under Termux on Android, whose libc isn't Linux's.
cross() {
	local target=$1
	shift
	need cargo-zigbuild "pip install -r scripts/requirements.txt"
	if command -v rustup >/dev/null 2>&1; then
		rustup target add "$target" >/dev/null 2>&1 || {
			echo "error: rustup couldn't add $target" >&2
			exit 1
		}
	fi
	# For the icon and version of the Windows programs; see build.rs.
	GODL_RC="python3 -m ziglang rc" cargo-zigbuild zigbuild --release --locked --target "$target" "$@"
}

# summary PATTERN lists what's in dist/.
summary() {
	(cd dist && ls -lh $1 | awk '{printf "  %-36s %s\n", $NF, $5}')
}

newest() { ls -d "$1"/* 2>/dev/null | sort -V | tail -n1 || true; }

# android_sdk sets SDK and TOOLS, its newest build-tools.
android_sdk() {
	SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
	TOOLS="${ANDROID_BUILD_TOOLS:-$(newest "$SDK/build-tools")}"
	[ -d "$TOOLS" ] || { echo "error: no Android SDK with build-tools (set ANDROID_HOME)" >&2; exit 1; }
}
