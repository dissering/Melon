#ifndef MELON_RUNTIME_ROBLOX_LAUNCH_URI_H_
#define MELON_RUNTIME_ROBLOX_LAUNCH_URI_H_

#include <cstddef>
#include <string_view>

#include "melon/status.h"
#include "runtime/roblox_experience_launch_bridge.h"

namespace melon {
namespace runtime {

inline constexpr std::size_t kMaximumRobloxLaunchUriBytes = 64 * 1024;

Status ParseRobloxLaunchUri(std::string_view uri,
                            RobloxExperienceLaunchRequest* request);

Status ParseRobloxWebViewLaunchGame(std::string_view command,
                                    RobloxExperienceLaunchRequest* request);

}
}

#endif
