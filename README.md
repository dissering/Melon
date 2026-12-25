# <img width="48" src="packaging/io.github.dissering.Melon.svg">   Melon

Melon lets users visit Roblox experiences on their Linux desktops.

Melon is a runtime for Roblox on Linux: a C++ core (`melon-core`) that runs
the Android x86_64 Roblox client, driven by a Rust CLI (`melon`). Everything
is configured from one file, `~/.config/melon/config.json` — no settings
window needed.

Not affiliated with Roblox.

## Install

Build from source (needs CMake, a C++ compiler, SDL3, Vulkan, and Rust for
the CLI):

```sh
git clone --recurse-submodules https://github.com/dissering/Melon.git
cd Melon
make build
make install PREFIX=~/.local   # ~/.local/bin/melon-core
./install.sh                   # Rust CLI: ~/.local/bin/melon
melon doctor
```

## Usage

```sh
melon                              # open Roblox
melon play <roblox:/roblox-player: link or place id>
melon play --instance alt          # second, isolated instance
melon config --edit                # edit ~/.config/melon/config.json
melon update                       # update Melon from GitHub releases
```

## More

- [FAQ](FAQ.md)
- [FFlags guide](docs/FFLAGS.md)
- [Performance](docs/PERFORMANCE.md)
- [Textures and asset overlays](textures/README.md)

## License

Apache-2.0. See [LICENSE](LICENSE); Melon began as a fork of an Apache-2.0
upstream Roblox runtime.
