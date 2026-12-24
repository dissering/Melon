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

// Built-in present policy (there is no user override): follow the
// display refresh rate, unless the frame rate is unlimited, in which
// case frames present unthrottled (Immediate preferred, then Mailbox
// by the caller's mode filtering).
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
