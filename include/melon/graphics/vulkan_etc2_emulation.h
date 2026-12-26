#ifndef MELON_GRAPHICS_VULKAN_ETC2_EMULATION_H_
#define MELON_GRAPHICS_VULKAN_ETC2_EMULATION_H_

#include <vulkan/vulkan.h>

#include <chrono>
#include <cstdint>
#include <functional>
#include <vector>

#include "melon/graphics/etc2_decoder.h"
#include "melon/graphics/etc2_gpu_decoder.h"

namespace melon::graphics {

struct Etc2EmulatedFormat {
  VkFormat host_format = VK_FORMAT_UNDEFINED;
  EtcFormat etc_format = EtcFormat::kEtc2Rgb8;
};

bool LookupEmulatedEtc2Format(VkFormat format, Etc2EmulatedFormat* out);

VkFormatFeatureFlags EmulatedEtc2FormatFeatures(
    VkFormatFeatureFlags host_features);

bool Etc2UploadByteCounts(EtcFormat format, const VkExtent3D& extent,
                          std::uint32_t layer_count, VkDeviceSize* compressed,
                          VkDeviceSize* decoded);

bool Etc2ImageByteCounts(EtcFormat format, const VkExtent3D& extent,
                         std::uint32_t mip_levels, std::uint32_t layers,
                         std::uint32_t scale, VkDeviceSize* compressed,
                         VkDeviceSize* decoded);

struct EmulatedTextureBytes {
  VkDeviceSize compressed = 0;
  VkDeviceSize decoded = 0;
};

bool Etc2SupportAdvertised(const char* value);
bool Etc2SupportAdvertised();

bool Etc2BcTranscodeEnabled(const char* value);

bool GpuBcTranscodeSupported(const VkPhysicalDeviceProperties& properties);

inline constexpr std::uint32_t kSmallTextureMaxExtent = 64;
std::uint32_t SmallTextureUpscale(const char* value);

std::uint32_t SmallTextureScale(std::uint32_t width, std::uint32_t height,
                                std::uint32_t upscale,
                                std::uint32_t override_upscale);

VkDeviceSize Etc2HostBlockCount(const VkExtent3D& extent,
                                std::uint32_t mip_levels, std::uint32_t layers,
                                std::uint32_t scale);

inline constexpr double kEncodeBudgetShare = 0.1;
inline constexpr double kEncodeBudgetBurstNs = 16e6;
class Etc2EncodeBudget {
 public:
  Etc2EncodeBudget(double share, double burst_ns)
      : share_(share), burst_ns_(burst_ns), available_ns_(burst_ns) {}
  bool Take(double cost_ns, std::uint64_t now_ns);
  void Charge(double cost_ns, std::uint64_t now_ns);
  void Refund(double cost_ns);

 private:
  void Refill(std::uint64_t now_ns);

  double share_;
  double burst_ns_;
  double available_ns_;
  std::uint64_t last_ns_ = 0;
};

inline constexpr VkDeviceSize kEtc2StagingBlockBytes = 16 * 1024 * 1024;

inline constexpr std::uint64_t kEtc2StagingIdleNs = 30'000'000'000;

struct Etc2SubmitWait {
  VkSemaphore semaphore = VK_NULL_HANDLE;
  std::uint64_t value = 0;
  std::vector<VkCommandBuffer> decode_commands;
};

std::uint64_t Etc2FailureCount(const char* message);

class VulkanEtc2Emulation final {
 public:
  explicit VulkanEtc2Emulation(
      VkDeviceSize staging_block_bytes = kEtc2StagingBlockBytes,
      std::uint64_t staging_idle_ns = kEtc2StagingIdleNs,
      bool background_staging = true);
  ~VulkanEtc2Emulation();
  VulkanEtc2Emulation(const VulkanEtc2Emulation&) = delete;
  VulkanEtc2Emulation& operator=(const VulkanEtc2Emulation&) = delete;

  bool PhysicalDeviceNeedsEmulation(VkPhysicalDevice physical_device,
                                    PFN_vkGetPhysicalDeviceFeatures host);

  void RegisterDevice(VkDevice device, VkPhysicalDevice physical_device,
                      bool emulated,
                      const VkPhysicalDeviceMemoryProperties& memory,
                      PFN_vkGetDeviceProcAddr get_device_proc_addr,
                      bool timeline_semaphore = false,
                      bool bc_textures = false, bool bc_fallback = false);
  using MemoryBudgetQuery =
      std::function<bool(VkPhysicalDeviceMemoryBudgetPropertiesEXT*)>;
  void SetMemoryBudgetQuery(VkDevice device, MemoryBudgetQuery query);
  void DestroyDevice(VkDevice device, bool park_gpu_decoder = false);
  void DropParkedGpuDecoder(VkDevice device);

  void RegisterQueue(VkDevice device, VkQueue queue,
                     std::uint32_t queue_family);
  bool EnableGpuDecode(VkDevice device, VkQueue queue,
                       std::uint32_t queue_family);
  void SetEncoderBuildWait(std::chrono::milliseconds wait);
  bool EncoderPending() const;
  bool EncoderBuilding(VkDevice device);
  void FinishEncoder(VkQueue queue);

  VkResult CreateImage(VkDevice device, const VkImageCreateInfo* create_info,
                       const VkAllocationCallbacks* allocator, VkImage* image);
  void DestroyImage(VkDevice device, VkImage image,
                    const VkAllocationCallbacks* allocator);
  VkResult CreateImageView(VkDevice device,
                           const VkImageViewCreateInfo* create_info,
                           const VkAllocationCallbacks* allocator,
                           VkImageView* view);
  VkResult CreateSampler(VkDevice device, const VkSamplerCreateInfo* create_info,
                         const VkAllocationCallbacks* allocator,
                         VkSampler* sampler);
  VkResult CreateDescriptorSetLayout(
      VkDevice device, const VkDescriptorSetLayoutCreateInfo* create_info,
      const VkAllocationCallbacks* allocator, VkDescriptorSetLayout* layout);
  void TrackAllocation(VkDevice device, const VkMemoryAllocateInfo* info,
                       VkDeviceMemory memory);
  VkResult BindBufferMemory(VkDevice device, VkBuffer buffer,
                            VkDeviceMemory memory, VkDeviceSize offset);
  VkResult BindBufferMemory2(VkDevice device, std::uint32_t count,
                             const VkBindBufferMemoryInfo* infos);
  VkResult MapMemory(VkDevice device, VkDeviceMemory memory,
                     VkDeviceSize offset, VkDeviceSize size,
                     VkMemoryMapFlags flags, void** data);
  VkResult MapMemory2(VkDevice device, const VkMemoryMapInfo* info,
                      void** data);
  void UnmapMemory(VkDevice device, VkDeviceMemory memory);
  VkResult UnmapMemory2(VkDevice device, const VkMemoryUnmapInfo* info);
  void FreeMemory(VkDevice device, VkDeviceMemory memory,
                  const VkAllocationCallbacks* allocator);
  void DestroyBuffer(VkDevice device, VkBuffer buffer,
                     const VkAllocationCallbacks* allocator);
  void CmdCopyBufferToImage(VkDevice device, VkCommandBuffer command_buffer,
                            VkBuffer source, VkImage destination,
                            VkImageLayout layout, std::uint32_t region_count,
                            const VkBufferImageCopy* regions);
  void CmdCopyBufferToImage2(VkDevice device, VkCommandBuffer command_buffer,
                             const VkCopyBufferToImageInfo2* info);
  void CmdCopyImage(VkDevice device, VkCommandBuffer command_buffer,
                    VkImage source, VkImageLayout source_layout,
                    VkImage destination, VkImageLayout destination_layout,
                    std::uint32_t region_count, const VkImageCopy* regions);
  void CmdCopyImage2(VkDevice device, VkCommandBuffer command_buffer,
                     const VkCopyImageInfo2* info);
  void CmdCopyImageToBuffer(VkDevice device, VkCommandBuffer command_buffer,
                            VkImage source, VkImageLayout layout,
                            VkBuffer destination, std::uint32_t region_count,
                            const VkBufferImageCopy* regions);
  void CmdCopyImageToBuffer2(VkDevice device, VkCommandBuffer command_buffer,
                             const VkCopyImageToBufferInfo2* info);
  void CmdBlitImage(VkDevice device, VkCommandBuffer command_buffer,
                    VkImage source, VkImageLayout source_layout,
                    VkImage destination, VkImageLayout destination_layout,
                    std::uint32_t region_count, const VkImageBlit* regions,
                    VkFilter filter);
  void CmdBlitImage2(VkDevice device, VkCommandBuffer command_buffer,
                     const VkBlitImageInfo2* info);
  void CmdPipelineBarrier(VkDevice device, VkCommandBuffer command_buffer,
                          VkPipelineStageFlags source_stage,
                          VkPipelineStageFlags destination_stage,
                          VkDependencyFlags flags, std::uint32_t memory_count,
                          const VkMemoryBarrier* memory,
                          std::uint32_t buffer_count,
                          const VkBufferMemoryBarrier* buffers,
                          std::uint32_t image_count,
                          const VkImageMemoryBarrier* images);
  void CmdPipelineBarrier2(VkDevice device, VkCommandBuffer command_buffer,
                           const VkDependencyInfo* dependency);
  void CmdWaitEvents(VkDevice device, VkCommandBuffer command_buffer,
                     std::uint32_t event_count, const VkEvent* events,
                     VkPipelineStageFlags source_stage,
                     VkPipelineStageFlags destination_stage,
                     std::uint32_t memory_count, const VkMemoryBarrier* memory,
                     std::uint32_t buffer_count,
                     const VkBufferMemoryBarrier* buffers,
                     std::uint32_t image_count,
                     const VkImageMemoryBarrier* images);
  void CmdWaitEvents2(VkDevice device, VkCommandBuffer command_buffer,
                      std::uint32_t event_count, const VkEvent* events,
                      const VkDependencyInfo* dependencies);
  void CmdSetEvent2(VkDevice device, VkCommandBuffer command_buffer,
                    VkEvent event, const VkDependencyInfo* dependency);
  void DestroySampler(VkDevice device, VkSampler sampler,
                      const VkAllocationCallbacks* allocator);
  void DestroyImageView(VkDevice device, VkImageView view,
                        const VkAllocationCallbacks* allocator);
  void UpdateDescriptorSets(VkDevice device, std::uint32_t write_count,
                            const VkWriteDescriptorSet* writes,
                            std::uint32_t copy_count,
                            const VkCopyDescriptorSet* copies);
  void CmdPushDescriptorSet(VkDevice device, VkCommandBuffer command_buffer,
                            VkPipelineBindPoint bind_point,
                            VkPipelineLayout layout, std::uint32_t set,
                            std::uint32_t write_count,
                            const VkWriteDescriptorSet* writes);
  VkResult CreateDescriptorUpdateTemplate(
      VkDevice device, const VkDescriptorUpdateTemplateCreateInfo* create_info,
      const VkAllocationCallbacks* allocator,
      VkDescriptorUpdateTemplate* update_template);
  void DestroyDescriptorUpdateTemplate(VkDevice device,
                                       VkDescriptorUpdateTemplate update_template,
                                       const VkAllocationCallbacks* allocator);
  void UpdateDescriptorSetWithTemplate(VkDevice device, VkDescriptorSet set,
                                       VkDescriptorUpdateTemplate update_template,
                                       const void* data);
  void CmdPushDescriptorSetWithTemplate(
      VkDevice device, VkCommandBuffer command_buffer,
      VkDescriptorUpdateTemplate update_template, VkPipelineLayout layout,
      std::uint32_t set, const void* data);
  void CmdExecuteCommands(VkDevice device, VkCommandBuffer command_buffer,
                          std::uint32_t count,
                          const VkCommandBuffer* secondaries);

  Etc2SubmitWait PrepareSubmit(const VkCommandBuffer* command_buffers,
                               std::uint32_t count, bool allow_async = false,
                               VkQueue queue = VK_NULL_HANDLE);
  void ReleaseCommandBuffer(VkCommandBuffer command_buffer);
  bool HasCommands() const;
  void FinishStagingWork();

  EmulatedTextureBytes TextureBytes() const;
  Etc2GpuSpeed GpuSpeed(VkDevice device) const;
  bool EncodesFast(VkImage image) const;

  struct State;

 private:
  State* state_;
};

}

#endif
