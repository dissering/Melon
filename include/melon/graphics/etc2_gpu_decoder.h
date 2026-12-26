#ifndef MELON_GRAPHICS_ETC2_GPU_DECODER_H_
#define MELON_GRAPHICS_ETC2_GPU_DECODER_H_

#include <vulkan/vulkan.h>

#include <array>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <string>

#include "melon/graphics/etc2_decoder.h"

namespace melon::graphics {

struct Etc2GpuJob {
  EtcFormat format = EtcFormat::kEtc2Rgb8;
  std::uint32_t blocks_wide = 0;
  std::uint32_t blocks_high = 0;
  std::uint32_t layers = 1;
  VkDeviceSize source_offset = 0;
  std::uint32_t source_row_blocks = 0;
  std::uint32_t source_layer_blocks = 0;
  VkDeviceSize destination_offset = 0;
  bool transcode = false;
  bool rgba_source = false;
  bool fast = false;
  bool scale = false;
  std::uint32_t scale_width = 0;
  std::uint32_t scale_height = 0;
  VkDeviceSize scale_texels_offset = 0;
};

constexpr VkDeviceSize kEtc2ScaleHeaderBytes = 16;

std::uint32_t Etc2GpuRowTexels(std::uint32_t blocks_wide);
VkDeviceSize Etc2GpuLayerBytes(EtcFormat format, std::uint32_t blocks_wide,
                               std::uint32_t blocks_high);
VkDeviceSize Etc2GpuOutputBytes(const Etc2GpuJob& job);

struct Etc2GpuSpeed {
  double transcode_ns = 0;
  double fast_transcode_ns = 0;
  double upscale_ns = 0;
};

struct Etc2GpuBinding {
  VkDescriptorPool pool = VK_NULL_HANDLE;
  VkDescriptorSet set = VK_NULL_HANDLE;
};

class Etc2GpuDecoder final {
 public:
  static std::unique_ptr<Etc2GpuDecoder> Create(
      VkDevice device, PFN_vkGetDeviceProcAddr get_device_proc_addr,
      std::string* error, bool build_transcode = true);
  ~Etc2GpuDecoder();
  Etc2GpuDecoder(const Etc2GpuDecoder&) = delete;
  Etc2GpuDecoder& operator=(const Etc2GpuDecoder&) = delete;

  bool CreateBinding(VkBuffer source, VkBuffer destination,
                     Etc2GpuBinding* binding);
  void DestroyBinding(const Etc2GpuBinding& binding);

  bool Record(VkCommandBuffer command_buffer, const Etc2GpuBinding& binding,
              const Etc2GpuJob* jobs, std::size_t count);

  static constexpr VkDeviceSize kJobEntryBytes = 36;
  static constexpr std::size_t kMaxBatchJobs = 23;
  static bool Batchable(const Etc2GpuJob& job);
  bool RecordJobEntries(VkCommandBuffer command_buffer, VkBuffer buffer,
                        VkDeviceSize offset, const Etc2GpuJob* jobs,
                        std::size_t count);
  bool RecordBatch(VkCommandBuffer command_buffer,
                   const Etc2GpuBinding& binding, const Etc2GpuJob* jobs,
                   const VkDeviceSize* entry_offsets, std::size_t count);

  bool SelfTest(VkQueue queue, std::uint32_t queue_family,
                const VkPhysicalDeviceMemoryProperties& memory,
                std::string* error,
                std::function<bool()>* transcode_check = nullptr);

  bool MeasureSpeed(VkQueue queue, std::uint32_t queue_family,
                    const VkPhysicalDeviceMemoryProperties& memory,
                    bool encode, Etc2GpuSpeed* speed, std::string* error);

  enum class ProbeStep { kMore, kDone, kFailed };
  bool PrepareSpeedProbe(std::uint32_t queue_family,
                         const VkPhysicalDeviceMemoryProperties& memory,
                         bool encode, std::string* error);
  bool SpeedProbePrepared() const { return speed_probe_ != nullptr; }
  ProbeStep StepSpeedProbe(VkQueue queue, Etc2GpuSpeed* speed,
                           std::string* error);
  void DropSpeedProbe();

  bool CanTranscode() const {
    return transcode_live_.load(std::memory_order_acquire);
  }
  bool CanScale() const { return scale_pipeline_ != VK_NULL_HANDLE; }

  bool BuildTranscode();
  bool TranscodeBuilt() const {
    return transcode_pipelines_[0].load(std::memory_order_acquire) !=
           VK_NULL_HANDLE;
  }
  void EnableTranscode();
  bool TranscodeExpected() const {
    return CanTranscode() || transcode_awaited_.load(std::memory_order_acquire);
  }
  void DisableTranscode();

  struct Procs;

 private:
  struct SpeedProbe;
  Etc2GpuDecoder() = default;
  bool Valid(const Etc2GpuJob& job) const;
  VkPipeline PipelineFor(const Etc2GpuJob& job) const;
  bool CreateBuffer(VkDeviceSize size, VkBufferUsageFlags usage,
                    const VkPhysicalDeviceMemoryProperties& memory,
                    VkMemoryPropertyFlags want, VkMemoryPropertyFlags fallback,
                    VkBuffer* buffer, VkDeviceMemory* allocation);

  VkDevice device_ = VK_NULL_HANDLE;
  std::unique_ptr<Procs> procs_;
  VkShaderModule shader_ = VK_NULL_HANDLE;
  VkDescriptorSetLayout set_layout_ = VK_NULL_HANDLE;
  VkPipelineLayout pipeline_layout_ = VK_NULL_HANDLE;
  VkPipeline pipeline_ = VK_NULL_HANDLE;
  VkShaderModule transcode_shader_ = VK_NULL_HANDLE;
  std::array<std::atomic<VkPipeline>, 2> transcode_pipelines_{};
  std::atomic<bool> transcode_live_{false};
  std::atomic<bool> transcode_awaited_{false};
  VkShaderModule scale_shader_ = VK_NULL_HANDLE;
  VkPipeline scale_pipeline_ = VK_NULL_HANDLE;
  std::unique_ptr<SpeedProbe> speed_probe_;
};

}

#endif
