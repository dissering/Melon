#ifndef MELON_GRAPHICS_VULKAN_ETC2_POLICY_H_
#define MELON_GRAPHICS_VULKAN_ETC2_POLICY_H_

#include <cstdint>

namespace melon::graphics {

// Levels a power-of-two `scale` adds above an image's own. Host level
// `top + k` then has the size of the image's level k.
std::uint32_t TopLevelCount(std::uint32_t scale);

// Unset or anything but "0" means on.
bool OnUnlessZero(const char* value);

}  // namespace melon::graphics

#endif  // MELON_GRAPHICS_VULKAN_ETC2_POLICY_H_
