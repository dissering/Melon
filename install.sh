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

# Desktop shortcuts when the C++ core is installed alongside:
# "Melon" opens the launcher, "Melon (Game)" goes straight to the game.
if [ -x "$PREFIX/bin/melon-core" ]; then
    APPS_DIR="$PREFIX/share/applications"
    mkdir -p "$APPS_DIR"
    cat > "$APPS_DIR/io.github.dissering.Melon.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Melon
GenericName=Roblox Player
Comment=Play Roblox on Linux
Exec=env SDL_VIDEODRIVER=wayland,x11 MELON_OPEN_GAME_DIRECTLY=0 $PREFIX/bin/melon-core %u
Icon=io.github.dissering.Melon
StartupWMClass=io.github.dissering.Melon
Categories=Game;
Terminal=false
MimeType=x-scheme-handler/roblox;x-scheme-handler/roblox-player;
X-Melon-Managed=true
Actions=settings;

[Desktop Action settings]
Name=Settings
Exec=$PREFIX/bin/melon-core --settings
EOF
    cat > "$APPS_DIR/io.github.dissering.Melon-game.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Melon (Game)
GenericName=Roblox Player
Comment=Play Roblox on Linux (straight to the game, no launcher)
Exec=env SDL_VIDEODRIVER=wayland,x11 $PREFIX/bin/melon-core --play %u
Icon=io.github.dissering.Melon
StartupWMClass=io.github.dissering.Melon
Categories=Game;
Terminal=false
X-Melon-Managed=true
EOF
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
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
