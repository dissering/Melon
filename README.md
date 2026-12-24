<img src="https://raw.githubusercontent.com/dissering/Melon/main/packaging/io.github.dissering.Melon.svg" width="96" alt="Melon logo">

# Melon

Roblox on Linux, tuned for desktop play — as a simple CLI. A standalone
fork of [Nightcap](https://github.com/CoderDayton/nightcap) (itself a
Mocktail fork): the C++ core here is rebranded to Melon and no longer
needs a Nightcap install, and the front-end is a Rust CLI instead of a
settings window.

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
Removed upstream extras: test suite, benchmarks, the standalone
`melon-vr-probe` binary, support-bundle/trace scripts, website and
screenshots, and release-only workflows. Diagnostic code paths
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
sessions, experimental VR (`vr: off|on|auto`).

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
One process per named instance.

## Usage

```sh
melon                        # open Roblox (no launcher window)
melon play <URI>             # join a roblox:/roblox-player: link directly
melon play --dry-run         # show the core command, launch nothing
melon --version
```

## Credits & license

Melon is a fork of Nightcap, which is a fork of
[komaruworld/mocktail](https://github.com/komaruworld/mocktail).
Apache License 2.0 (see `LICENSE`); third-party components keep
their own licenses.

