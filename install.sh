#!/bin/sh
# Install the Melon Rust CLI for the current user: ~/.local/bin/melon.
# The C++ core (melon-core) is built separately from the repository root:
#   git submodule update --init --recursive
#   make build && make install PREFIX=~/.local
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
SRC_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
CARGO="${CARGO:-cargo}"

if ! command -v "$CARGO" >/dev/null 2>&1; then
    echo "error: cargo not found. Install Rust first: https://rustup.rs" >&2
    exit 1
fi

# Keep build artifacts off noexec mounts (e.g. SMB shares) by default.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${TMPDIR:-/tmp}/melon-cli-target}"

mkdir -p "$PREFIX/bin" "$PREFIX/share/icons/hicolor/scalable/apps"

"$CARGO" build --release --manifest-path "$SRC_DIR/crates/melon-cli/Cargo.toml"
cp "$CARGO_TARGET_DIR/release/melon" "$PREFIX/bin/melon"
chmod +x "$PREFIX/bin/melon"

"$CARGO" build --release --manifest-path "$SRC_DIR/crates/apk-provider/Cargo.toml"
cp "$CARGO_TARGET_DIR/release/direct_apkpure" "$PREFIX/bin/direct_apkpure"
chmod +x "$PREFIX/bin/direct_apkpure"

if [ -f "$SRC_DIR/melon.svg" ]; then
    cp "$SRC_DIR/melon.svg" "$PREFIX/share/icons/hicolor/scalable/apps/melon.svg"
fi

# Create the config file on first install (never overwrites your edits).
"$PREFIX/bin/melon" init || true
"$PREFIX/bin/melon" install-handler || true

echo "Installed: $PREFIX/bin/melon"
echo "Config:    $("$PREFIX/bin/melon" config)"
echo "Run:       melon            # opens Roblox via melon-core"
echo "Check:     melon doctor"
echo "Note:      build/install the C++ core (melon-core) from the repo root,"
echo "           or set \"backend\" in the config file to an existing core binary."
