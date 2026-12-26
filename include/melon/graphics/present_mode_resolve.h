#ifndef MELON_GRAPHICS_PRESENT_MODE_RESOLVE_H_
#define MELON_GRAPHICS_PRESENT_MODE_RESOLVE_H_

#include <string_view>

namespace melon {
namespace graphics {

enum class PresentModePolicy {
  kHostDefault,
  kVsync,
  kUnthrottled,
};

inline PresentModePolicy ResolvePresentModePolicy(
    std::string_view vsync_value, std::string_view frame_rate_value) {
  if (vsync_value == "on" || vsync_value == "1") {
    return PresentModePolicy::kVsync;
  }
  if (vsync_value == "off" || vsync_value == "0") {
    return PresentModePolicy::kUnthrottled;
  }
  if (frame_rate_value == "unlimited") {
    return PresentModePolicy::kUnthrottled;
  }
  return PresentModePolicy::kVsync;
}

}
}

#endif
