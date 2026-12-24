#ifndef MELON_GRAPHICS_ANDROID_VULKAN_WSI_ADAPTER_H_
#define MELON_GRAPHICS_ANDROID_VULKAN_WSI_ADAPTER_H_

#include <vulkan/vulkan.h>

#include <string>
#include <vector>

#include "melon/status.h"

namespace melon {
namespace graphics {

inline constexpr char kAndroidSurfaceExtension[] =
    "VK_KHR_android_surface";

// VK_SUBOPTIMAL_KHR still returns a usable image. Roblox handles it as a fatal
// error, so accept it until the host reports a real out-of-date surface.
VkResult NormalizeAndroidSwapchainResult(VkResult result);

// Returned storage owns the translated extension names.
Status TranslateAndroidVulkanInstanceExtensions(
    const std::vector<std::string>& android_extensions,
    const std::vector<std::string>& host_wsi_extensions,
    std::vector<std::string>* host_extensions);

}  // namespace graphics
}  // namespace melon

#endif  // MELON_GRAPHICS_ANDROID_VULKAN_WSI_ADAPTER_H_
