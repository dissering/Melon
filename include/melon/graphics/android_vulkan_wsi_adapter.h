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

VkResult NormalizeAndroidSwapchainResult(VkResult result);

Status TranslateAndroidVulkanInstanceExtensions(
    const std::vector<std::string>& android_extensions,
    const std::vector<std::string>& host_wsi_extensions,
    std::vector<std::string>* host_extensions);

}
}

#endif
