#ifndef MELON_RUNTIME_SETTINGS_LAUNCHER_H_
#define MELON_RUNTIME_SETTINGS_LAUNCHER_H_

#include <filesystem>
#include <string>
#include <vector>

#include "runtime/environment.h"

namespace melon {
namespace runtime {


std::filesystem::path FindSettingsWindow(const Environment& environment);

bool ExecSettingsWindow(const Environment& environment, bool settings_page,
                        const std::vector<std::string>& game_arguments,
                        std::string* error);

}
}

#endif
