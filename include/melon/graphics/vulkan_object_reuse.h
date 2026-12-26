#ifndef MELON_GRAPHICS_VULKAN_OBJECT_REUSE_H_
#define MELON_GRAPHICS_VULKAN_OBJECT_REUSE_H_

#include <vulkan/vulkan.h>

#include <string>
#include <utility>

namespace melon::graphics {

std::string VulkanInstanceKey(const VkInstanceCreateInfo& info);
std::string VulkanDeviceKey(VkPhysicalDevice physical_device,
                            const VkDeviceCreateInfo& info);

template <typename Handle>
class KeptVulkanObject final {
 public:
  Handle Keep(Handle handle, std::string key) {
    Handle displaced = handle_;
    handle_ = handle;
    key_ = std::move(key);
    return displaced;
  }

  Handle Take(const std::string& key) {
    if (handle_ == VK_NULL_HANDLE || key != key_) {
      return VK_NULL_HANDLE;
    }
    Handle taken = handle_;
    handle_ = VK_NULL_HANDLE;
    key_.clear();
    return taken;
  }

  Handle Held() const { return handle_; }

 private:
  Handle handle_ = VK_NULL_HANDLE;
  std::string key_;
};

}

#endif
