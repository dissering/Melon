#ifndef MELON_RUNTIME_SETTINGS_LAUNCHER_H_
#define MELON_RUNTIME_SETTINGS_LAUNCHER_H_

#include <filesystem>
#include <string>
#include <vector>

#include "runtime/environment.h"

namespace melon {
namespace runtime {

// The settings window is its own program, so that GTK stays out of the
// process that loads Roblox.

// Path of the settings window program, or empty when there is none to run.
// MELON_SETTINGS_HELPER names it outright: it must be an absolute path to
// a regular executable file, and nothing else is tried when it is set.
// Otherwise the program is looked for under MELON_PROJECT_ROOT, then
// beside this executable and in its install directories.
std::filesystem::path FindSettingsWindow(const Environment& environment);

// Replaces this process with the settings window, which opens on Home, or on
// its first settings page with `settings_page`. Returns only on failure, with
// `error` worded for the failure dialog a menu start shows.
bool ExecSettingsWindow(const Environment& environment, bool settings_page,
                        const std::vector<std::string>& game_arguments,
                        std::string* error);

}  // namespace runtime
}  // namespace melon

#endif  // MELON_RUNTIME_SETTINGS_LAUNCHER_H_
