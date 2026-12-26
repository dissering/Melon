#ifndef MELON_GRAPHICS_VULKAN_ETC2_POLICY_H_
#define MELON_GRAPHICS_VULKAN_ETC2_POLICY_H_

#include <cstdint>

namespace melon::graphics {

std::uint32_t TopLevelCount(std::uint32_t scale);

bool OnUnlessZero(const char* value);

}

#endif
