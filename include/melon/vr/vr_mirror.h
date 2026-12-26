#ifndef MELON_VR_MIRROR_H_
#define MELON_VR_MIRROR_H_

#include <vulkan/vulkan.h>

#include <cstdint>
#include <string>

#include "melon/vr/vr_mirror_shm.h"

namespace melon::vr {

struct MirrorVkProcs {
  PFN_vkCreateBuffer CreateBuffer = nullptr;
  PFN_vkDestroyBuffer DestroyBuffer = nullptr;
  PFN_vkGetBufferMemoryRequirements GetBufferMemoryRequirements = nullptr;
  PFN_vkAllocateMemory AllocateMemory = nullptr;
  PFN_vkFreeMemory FreeMemory = nullptr;
  PFN_vkBindBufferMemory BindBufferMemory = nullptr;
  PFN_vkMapMemory MapMemory = nullptr;
  PFN_vkUnmapMemory UnmapMemory = nullptr;
  PFN_vkCmdCopyImageToBuffer CmdCopyImageToBuffer = nullptr;
  PFN_vkCmdPipelineBarrier CmdPipelineBarrier = nullptr;
  PFN_vkGetPhysicalDeviceMemoryProperties GetPhysicalDeviceMemoryProperties =
      nullptr;
};

class VrMirror {
 public:
  VrMirror() = default;
  ~VrMirror();
  VrMirror(const VrMirror&) = delete;
  VrMirror& operator=(const VrMirror&) = delete;

  bool enabled() const { return mapping_ != nullptr; }

  bool Open(const std::string& shm_name, std::uint32_t width,
            std::uint32_t height, std::string* error);
  void Close();

  bool EnsureStaging(const MirrorVkProcs& vk, VkDevice device,
                     VkPhysicalDevice physical, std::uint32_t width,
                     std::uint32_t height, std::string* error);
  void DestroyStaging(const MirrorVkProcs& vk);

  void RecordEyeCopy(const MirrorVkProcs& vk, VkCommandBuffer cmd, int eye,
                     VkImage source, VkImageLayout final_layout,
                     std::uint32_t width, std::uint32_t height);

  void Publish(std::uint64_t frame, VkFormat format, std::uint32_t width,
               std::uint32_t height, std::uint64_t now_ns);

  std::uint64_t published_pairs() const { return published_pairs_; }
  std::uint32_t staging_width() const { return staging_width_; }
  std::uint32_t staging_height() const { return staging_height_; }
  const void* mapping() const { return mapping_; }

  void PublishFromBytesForTest(std::uint64_t frame, VkFormat format,
                               std::uint32_t width, std::uint32_t height,
                               std::uint64_t now_ns, const void* eye0,
                               const void* eye1);

 private:
  void* mapping_ = nullptr;
  std::uint64_t mapping_bytes_ = 0;
  std::string shm_name_;
  VkBuffer staging_[2] = {VK_NULL_HANDLE, VK_NULL_HANDLE};
  VkDeviceMemory staging_memory_[2] = {VK_NULL_HANDLE, VK_NULL_HANDLE};
  void* staging_map_[2] = {nullptr, nullptr};
  std::uint32_t staging_width_ = 0;
  std::uint32_t staging_height_ = 0;
  VkDevice staging_device_ = VK_NULL_HANDLE;
  std::uint64_t published_pairs_ = 0;
};

}

#endif
