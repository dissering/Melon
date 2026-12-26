#ifndef MELON_RUNTIME_LAUNCHER_H_
#define MELON_RUNTIME_LAUNCHER_H_

#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/software_rendering.h"

namespace melon::launcher {

inline constexpr char kSkipLauncherVariable[] = "MELON_SKIP_LAUNCHER";
inline constexpr char kPlayProgramVariable[] = "MELON_PLAY_PROGRAM";
inline constexpr char kFromLauncherVariable[] = "MELON_FROM_LAUNCHER";

bool Launchable(std::string_view link);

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

void AddSkipLauncher(std::vector<std::string>* environment,
                     char* const* inherited);

struct PlayCommand {
  std::vector<std::string> arguments;
  std::vector<std::string> environment;
};
PlayCommand BuildPlayCommand(const std::string& program,
                             const std::vector<std::string>& options,
                             const std::string& link, char* const* inherited,
                             const SoftwareRendering& rendering = {});

}

#endif
