// The launcher is the settings window opened on Home before the game. It runs
// as its own program, which Melon is replaced with, and its Play and joins
// start Melon again, beside it.
#ifndef MELON_RUNTIME_LAUNCHER_H_
#define MELON_RUNTIME_LAUNCHER_H_

#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/software_rendering.h"

namespace melon::launcher {

// Set on a restart so the game comes back without the launcher.
inline constexpr char kSkipLauncherVariable[] = "MELON_SKIP_LAUNCHER";
// The program the launcher's Play and joins start.
inline constexpr char kPlayProgramVariable[] = "MELON_PLAY_PROGRAM";
// Marks a game the launcher started. Melon zeroes a link in argv after
// reading it, so restarts only get it back from what this marker saves.
inline constexpr char kFromLauncherVariable[] = "MELON_FROM_LAUNCHER";

// Whether Melon opens `link` from its command line.
bool Launchable(std::string_view link);

// A place ID, a roblox.com game page (a private server's link code kept), a
// private server's share link, a copied server link or a roblox:// link, as a
// link Melon can launch. Otherwise nullopt, with `error` saying what to
// paste.
std::optional<std::string> JoinLinkFromInput(std::string_view input,
                                             std::string* error);

struct LauncherGate {
  bool run_mode = true;
  bool has_link = false;
  bool headless = false;
  bool force_run_latest = false;
  bool isolated_canary = false;
  bool skip_requested = false;
  bool open_game_directly = false;
  bool play = false;
};
bool ShouldShowLauncher(const LauncherGate& gate);

// Sets MELON_SKIP_LAUNCHER=1 in a restart's environment. An empty list
// means the restart inherits `inherited`, so that is copied in first.
void AddSkipLauncher(std::vector<std::string>* environment,
                     char* const* inherited);

// What the launcher's Play or a join runs: `program <options> --play` or
// `program <options> <link>`, with `inherited` minus the window's own
// variables. `options` are those Melon was started with.
// `rendering` is what the launcher set for itself, which the game must not get.
struct PlayCommand {
  std::vector<std::string> arguments;
  std::vector<std::string> environment;
};
PlayCommand BuildPlayCommand(const std::string& program,
                             const std::vector<std::string>& options,
                             const std::string& link, char* const* inherited,
                             const SoftwareRendering& rendering = {});

}  // namespace melon::launcher

#endif  // MELON_RUNTIME_LAUNCHER_H_
