<div align="center">
  <img src="packaging/io.github.dissering.Melon.svg" width="120" alt="Melon logo">
  <h1>Melon</h1>
  <p>
    <a href="https://github.com/dissering/Melon/actions/workflows/ci.yml"><img src="https://github.com/dissering/Melon/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/dissering/Melon/stargazers"><img src="https://img.shields.io/github/stars/dissering/Melon?style=flat" alt="Stars"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
  </p>
</div>

Melon is Roblox on Linux, tuned for desktop play and driven from a
simple CLI. It is a standalone fork that keeps up with Roblox
updates, with a Rust front-end,
multi-instance support and more. It runs the Android `x86_64` Roblox
client on Linux, including a Linux userspace hosted by FreeBSD's
Linuxulator. It provides the Android ABI and JNI pieces the client
expects, then connects them to SDL3 and Vulkan or OpenGL on the
Linux side.

```
Roblox APK -> signature and ABI checks -> Bionic + JNI -> SDL3 + Vulkan/OpenGL
```

Melon is an independent community project. It is not affiliated with
Roblox Corporation or VinegarHQ and does not distribute the Roblox
client.

---

## Layout

| Piece | What it is |
| --- | --- |
| repository root (`src/`, `include/`, `cmake/`) | C++ core (`melon-core`): Android x86_64 Roblox runtime on Linux (Linuxulator on FreeBSD), SDL3 + Vulkan/OpenGL |
| `crates/melon-cli` | Rust CLI (`melon`): config file, launch, history, FFlags, multi-instance |
| `packaging/` | Desktop/AppImage/Flatpak/distro packaging for Melon |

This fork is deliberately lean — only the launcher/core source.
Removed upstream extras: test suite, benchmarks, all VR/OpenXR
support, support-bundle/trace scripts, website (except the Discord
join page) and screenshots, and release-only workflows. Diagnostic code paths
*inside* the core that the runtime itself calls were kept.

## Build & install

Core (needs CMake 3.20+, C++17 compiler, SDL 3.4+, SDL3_ttf, Vulkan,
EGL, libplacebo, fontconfig, libcurl, OpenSSL, libelf, libyaml,
libpng, minizip, Capstone 5, utf8proc, nlohmann-json, GTK 4,
libadwaita, WebKitGTK; FFmpeg's libavcodec optional):

```sh
git clone --recurse-submodules https://github.com/dissering/Melon.git
cd Melon
make build
make install PREFIX=~/.local    # installs ~/.local/bin/melon-core
```

CLI (Rust, stable):

```sh
./install.sh                    # ~/.local/bin/melon + icon + config + URL handler
melon doctor
melon                           # open Roblox
```

## Config — one file, no UI

Everything is edited in `~/.config/melon/config.json` (XDG path) with
your favourite editor (`melon config --edit`). On launch Melon syncs
the relevant keys into the core's `config.yaml`/`fflags.json` in the
same directory, preserving comments. Delete the file and run
`melon init` to reset. See `config.example.json` for every key.

Highlights: renderer (`graphics_backend`/`use_opengl`), frame-rate
cap/VSync/GameMode, window/HiDPI/close-on-leave, device presets
(PC/mobile/console) + touch, Discord Rich Presence + Join button,
FPS/ping/server-location overlays, launch presets, launch history
(`melon history`, `melon rejoin`, `melon search`), Fast Flags with
named presets and JSON import, asset-overlay mods, libsecret
sessions, self-updates from GitHub releases. (No VR: OpenXR support
was removed from this fork.)

## Multi-instance

```sh
melon                                   # instance "default" (normal dirs)
melon play --instance alt               # isolated second instance
melon instance start beta <URI>         # background instance
melon instance list / logs NAME / stop NAME
```

Named instances get isolated config/data/state dirs under
`~/.local/state/melon/instances/<name>/`, seeded from the main
instance's core config, so each has its own sign-in session.
One process per named instance. Use at your own risk: upstream
refused this feature because Roblox's Terms of Use restrict running
several clients, and accounts can be suspended for it (see the FAQ).

## Usage

```sh
melon                        # open Roblox (no launcher window)
melon play <URI>             # join a roblox:/roblox-player: link directly
melon play --dry-run         # show the core command, launch nothing
melon --version
```

## Updates, installation, and Elixir features on Linux

**Auto-update:** `melon update` checks GitHub releases (throttled to
`update_check_interval_hours`, default 24) and installs newer CLI/core
tarballs after `SHA256SUMS` verification; the core update is skipped
while any instance is running. Modes: `update_mode`
(`auto|notify|off`, default `auto`) for Melon itself, and
`melon_updates` (`auto|notify|off`) synced to the core's
`updates.melon`. Release assets are built by
`.github/workflows/release.yml` on `v*` tags — none are published
yet, so until the first tag `melon update --check` reports no
release. Roblox payload updates stay with the core: automatic
verified downloads with previous-good rollback.

**Installing a specific Roblox build:** `melon install` shows
backend/payload status (via the sibling `melon_updater` when
present); `melon install <libroblox.so|Roblox.apk>` extracts/sets
`roblox_library` and plays (`--no-play` only sets it);
`melon install --rollback` restores the previous payload.

| Elixir feature (Windows/Tauri) | Melon (Linux/CLI) |
| --- | --- |
| Install & play, select APK, manage versions | `melon install [PATH\|--status\|--rollback]` |
| `Elixir.exe --install` (separate installer/upgrade) | `melon --install` |
| Continue row, details, play time, rejoin server | `melon history`, `melon rejoin [TEXT]` |
| Game covers on Home/Continue | No web UI on Linux CLI — history lists the same games by URI/time/profile |
| Remove from history / clear history | `melon history --forget TEXT`, `--clear` |
| Ctrl+K search games and settings | `melon search TEXT` |
| Profiles/accounts, several at once, links use selected profile | Named instances (`melon accounts`, `instance_accounts` labels, `active_instance`); each instance has its own sign-in session |
| Fast Flags presets, searchable editor (with flag descriptions), JSON import | `fflags`/`fflag_presets` in config, `melon fflags search/describe/import` |
| Mods / local assets | `melon assets [--list\|--create]`, overlay dirs (below) |
| Discord Rich Presence + Join (public servers only) | Synced `discord_*` keys incl. `discord_join_public_only` |
| Renderer: Automatic (Vulkan first), ANGLE, OpenGL | `graphics_backend: auto\|direct-vulkan\|angle-vulkan\|opengl` |
| Interface animations, WebView2, Mesa Dozen, Task Manager names | Windows-only — not applicable, not ported |

## Plugins, textures and assets

**Plugins** are small sandboxed JavaScript add-ons (panels over the
game, Discord presence, media panels…) that run only with the
permissions approved at install. Manage them on the Plugins page of
the core settings window (`melon-core --settings`), or by hand:
copy a folder with `plugin.json` + entry script into
`~/.config/melon/plugins/<id>/` (folder name must match `id`; it
starts Off and needs approval in Settings). State lives in
`~/.config/melon/plugins/state.json`; logs are `[plugins]` lines in
`~/.local/state/melon/logs/sessions/`. Full guide, permission list
and examples: [docs/plugins/README.md](docs/plugins/README.md),
[reference](docs/plugins/reference.md), [panels](docs/plugins/panels.md).

**Texture overrides** are PNGs named `<FNV-1a hash>_<width>x<height>.png`
in `~/.config/melon/textures/` (`MELON_TEXTURE_OVERRIDE_DIR` relocates
them; `MELON_TEXTURE_DUMP_DIR` dumps what Roblox uploads so you can
find a hash). **Asset overlay** files replace files Roblox ships
(cursors, fonts, sounds) at the same relative path under
`~/.local/share/melon/asset_overlay/` — the Sober layout, so Sober
overlay folders copy across (`MELON_ASSET_OVERLAY_DIR`,
`MELON_ASSET_TRACE=1` for `[asset] open/miss` logging). Details in
[textures/README.md](textures/README.md); `melon assets --create`
makes the overlay directory.

## Settings window and docs

The core still ships its upstream settings window
(`melon-core --settings`): it edits the same `config.yaml`, and is
where plugins and FFlag overrides are managed. The Melon CLI does
not need it — `config.json` is enough for launching — but it remains
available, including for plugin approval.

More: [FAQ](FAQ.md) · [FFlags guide](docs/FFLAGS.md) ·
[Performance](docs/PERFORMANCE.md) · [Roadmap](docs/ROADMAP.md).
The Discord join button uses `site/join.html`, served when GitHub
Pages is enabled for this repo. No packages are published yet;
build from source (above).

## Credits & license

Melon began as a fork of an Apache-2.0 upstream Roblox runtime;
see LICENSE for the original copyright holders.
Apache License 2.0 (see `LICENSE`); third-party components keep
their own licenses.

