<img src="https://raw.githubusercontent.com/dissering/Melon/main/packaging/io.github.dissering.Melon.svg" width="96" alt="Melon logo">

# Melon

Roblox on Linux, tuned for desktop play — as a simple CLI. A standalone
fork of [Nightcap](https://github.com/CoderDayton/nightcap) (itself a
Mocktail fork): the C++ core here is rebranded to Melon and no longer
needs a Nightcap install, and the front-end is a Rust CLI (the core's
upstream settings window remains available but is not needed).

```
Roblox APK -> signature and ABI checks -> Bionic + JNI -> SDL3 + Vulkan/OpenGL
```

The APK is downloaded and verified on first launch and is not bundled.
Melon is an independent community project, not affiliated with Roblox
Corporation or VinegarHQ.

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
sessions. (No VR: OpenXR support was removed from this fork.)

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

Melon is a fork of Nightcap, which is a fork of
[komaruworld/mocktail](https://github.com/komaruworld/mocktail).
Apache License 2.0 (see `LICENSE`); third-party components keep
their own licenses.

