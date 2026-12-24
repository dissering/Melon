# Changelog

All notable changes to Melon. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## Unreleased

### Melon fork

- Standalone fork of the upstream Roblox-on-Linux runtime: the C++
  core is rebranded to `melon-core` (`~/.config/melon` paths,
  `MELON_*` environment variables, `io.github.dissering.Melon` app
  ID). No separate upstream install is needed.
- New Rust CLI (`crates/melon-cli`): everything is edited in one
  config file (`~/.config/melon/config.json`); there is no settings
  UI in the CLI. The core's upstream settings window remains
  available (`melon-core --settings`) but is not required.
- Multi-instance launching: `melon play --instance <name>` and
  `melon instance start|stop|list|logs`, with isolated
  config/data/session directories per instance.
- Launch presets, launch history with `rejoin`/`search`, Fast Flag
  presets with JSON import, Discord Rich Presence options,
  overlays, GameMode and window/device settings — all synced from
  the one config file to the core's `config.yaml`/`fflags.json`.
- Discord join button uses Melon's own `site/join.html`.
- Removed from this fork: VR/OpenXR support, the test suite,
  benchmarks, the standalone VR probe binary, support-bundle and
  trace scripts, the website (except the join page), screenshots,
  and release-only workflows.

Earlier upstream history is preserved in this repository's git
history before the Melon fork commit; see the Credits section of
the README for provenance.
