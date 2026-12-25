#!/bin/sh
# Melon UI launcher. Tauri's WebKitGTK 4.1 helpers use a compiled-in
# absolute libexec path; when the system package is absent, run under a
# mount namespace with the bundled helpers bound into place instead.
BIN="$(dirname "$0")/melon-ui.bin"
LIB="$HOME/.local/lib/melon-ui"
if [ -x /usr/libexec/webkit2gtk-4.1/WebKitNetworkProcess ]; then
  exec env LD_LIBRARY_PATH="$LIB${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$BIN" "$@"
fi
exec unshare -rm bash -c '
mount -t overlay overlay -o lowerdir=/usr/libexec,upperdir="$HOME/.local/share/ovl-upper",workdir="$HOME/.local/share/ovl-work" /usr/libexec 2>/dev/null
mkdir -p /usr/libexec/webkit2gtk-4.1
cp "$HOME/.local/lib/melon-ui/helpers"/WebKitNetworkProcess "$HOME/.local/lib/melon-ui/helpers"/WebKitWebProcess /usr/libexec/webkit2gtk-4.1/ 2>/dev/null
LD_LIBRARY_PATH="$HOME/.local/lib/melon-ui${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" exec "$0" "$@"' "$BIN" "$@"
