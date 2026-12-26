#ifndef MELON_GRAPHICS_PRESENT_MODE_POLICY_H_
#define MELON_GRAPHICS_PRESENT_MODE_POLICY_H_

#include <cstdint>
#include <cstdio>
#include <string_view>
#include <vector>

#include <vulkan/vulkan.h>

#include "melon/graphics/present_mode_resolve.h"

namespace melon {
namespace graphics {

int ResolveSwapInterval(PresentModePolicy policy, int requested);

PresentModePolicy CachedPresentModePolicy();

std::vector<VkPresentModeKHR>
FilterPresentModes(PresentModePolicy policy,
                   const std::vector<VkPresentModeKHR> &host_modes);
const char *PresentModePolicyName(PresentModePolicy policy);
const char *PresentModeKhrName(VkPresentModeKHR mode);

template <typename Create>
VkResult CreateSwapchainWithPresentModeFallback(VkSwapchainCreateInfoKHR &info,
                                                VkPresentModeKHR requested,
                                                Create create) {
  const VkResult result = create(info);
  if (result == VK_SUCCESS || info.presentMode == requested) {
    return result;
  }
  switch (result) {
  case VK_ERROR_OUT_OF_HOST_MEMORY:
  case VK_ERROR_OUT_OF_DEVICE_MEMORY:
  case VK_ERROR_DEVICE_LOST:
  case VK_ERROR_SURFACE_LOST_KHR:
  case VK_ERROR_NATIVE_WINDOW_IN_USE_KHR:
    return result;
  default:
    break;
  }
  std::fprintf(stderr,
               "  [vulkan] swapchain presentMode %s failed (%d); retrying "
               "with %s\n",
               PresentModeKhrName(info.presentMode), static_cast<int>(result),
               PresentModeKhrName(requested));
  info.presentMode = requested;
  return create(info);
}

std::uint32_t PreferSwapchainMinImageCount(PresentModePolicy policy,
                                           std::uint32_t requested,
                                           std::uint32_t min_images,
                                           std::uint32_t max_images);

}
}

#endif
