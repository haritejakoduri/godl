#!/usr/bin/env bash
# Builds godl from source and installs it for the current user.
# No sudo, no system-wide changes. Safe to re-run to update.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
INSTALL_DIR="${GODL_INSTALL_DIR:-$HOME/.local/bin}"

if ! command -v cargo >/dev/null 2>&1; then
	echo "error: cargo is not on PATH." >&2
	echo "Install Rust (https://rustup.rs), which needs no sudo either:" >&2
	echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
	exit 1
fi
if ! command -v cc >/dev/null 2>&1; then
	echo "error: no C compiler, which parts of godl need (Debian/Ubuntu: sudo apt install build-essential; macOS: xcode-select --install)." >&2
	exit 1
fi

NEW_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$REPO_DIR/Cargo.toml" | head -n1)"
OLD_VERSION=""
if [ -x "$INSTALL_DIR/godl" ]; then
	OLD_VERSION="$("$INSTALL_DIR/godl" --version 2>/dev/null | awk '{print $NF}' || true)"
fi

mkdir -p "$INSTALL_DIR"
echo "Building godl${NEW_VERSION:+ $NEW_VERSION}..."
(cd "$REPO_DIR" && cargo build --release --locked --bin godl)
# Moved into place, as a daemon may be running from the old file.
cp "${CARGO_TARGET_DIR:-$REPO_DIR/target}/release/godl" "$INSTALL_DIR/godl.new"
mv "$INSTALL_DIR/godl.new" "$INSTALL_DIR/godl"

if [ -z "$OLD_VERSION" ]; then
	echo "Installed godl${NEW_VERSION:+ $NEW_VERSION} to $INSTALL_DIR/godl"
elif [ "$OLD_VERSION" = "$NEW_VERSION" ]; then
	echo "godl $NEW_VERSION rebuilt at $INSTALL_DIR/godl (was already at this version; picks up any local source changes)"
else
	echo "Updated godl $OLD_VERSION -> $NEW_VERSION at $INSTALL_DIR/godl"
fi

case ":$PATH:" in
*":$INSTALL_DIR:"*) ;;
*)
	echo
	echo "NOTE: $INSTALL_DIR isn't on your PATH yet. Add this to your shell rc"
	echo "(~/.bashrc, ~/.zshrc, etc.) and open a new terminal:"
	echo "  export PATH=\"\$PATH:$INSTALL_DIR\""
	;;
esac

echo
echo "Done. Try: godl --help"
