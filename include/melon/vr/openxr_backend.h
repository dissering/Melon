#ifndef MELON_VR_OPENXR_BACKEND_H_
#define MELON_VR_OPENXR_BACKEND_H_

#include <vulkan/vulkan.h>

#include <array>
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <future>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <memory>

#include "melon/status.h"
#include "melon/vr/runtime_manifests.h"
#include "melon/vr/virtual_keyboard.h"
#include "melon/vr/vr_mirror.h"
#include "melon/vr/xr_actions.h"
#include "melon/vr/xr_controller.h"

namespace melon::vr {

namespace internal {
VkFormat PreferredEyeSwapchainFormat(VkFormat eye,
                                     const std::vector<std::int64_t>& available,
                                     bool prefer_srgb = false);
VkResult WaitForPresentDependencies(VkDevice device, VkQueue queue,
                                    const VkPresentInfoKHR& present,
                                    VkFence fence, PFN_vkResetFences reset,
                                    PFN_vkQueueSubmit submit,
                                    PFN_vkWaitForFences wait);
VkResult ChainPresentDependencies(VkDevice device, VkQueue queue,
                                  const VkPresentInfoKHR& present,
                                  VkSemaphore signal, PFN_vkQueueSubmit submit);
void RequestVulkanQueueSharing();
}

enum class VrBackendMode {
  kDisabled,
  kNativeOnly,
  kXrOutput,
};

bool PreferSrgbEyeSwapchain(const std::string &setting,
                            const std::string &runtime_name);
std::string VrRuntimeUnavailableHint(bool user_selected, const std::string& manifest);
VrBackendMode ResolveVrBackendMode(bool vr_enabled);
const char* VrBackendModeName(VrBackendMode mode);

struct ScriptedPoseSample {
  float position[3] = {0.f, 0.f, 0.f};
  float orientation[4] = {0.f, 0.f, 0.f, 1.f};
  float eye_offset[2][3] = {};
  float eye_fov[2][4] = {};
  VrHandPose hands[2];
  float floor_position[3] = {};
  float floor_orientation[4] = {0.f, 0.f, 0.f, 1.f};
  bool floor_valid = false;
  float controller_channels[28] = {};
  bool controllers_connected = false;
  std::uint64_t frame = 0;
  bool valid = false;
};

class GlesTransport;
enum class VrGraphicsApi { kVulkan, kOpenGles };

class OpenXrBackend final {
 public:
  OpenXrBackend() = default;
  ~OpenXrBackend();
  OpenXrBackend(const OpenXrBackend&) = delete;
  OpenXrBackend& operator=(const OpenXrBackend&) = delete;

  Status Arm(VrGraphicsApi graphics_api = VrGraphicsApi::kVulkan);
  Status AttachGlesContext(void *display, void *config, void *context,
                           void *egl_get_proc, void *(*resolve)(const char *));
  void DetachGlesContext(void *context);
  void NoteGlesPresent();
  void *WrapGlesProcAddress(const char *name, void *raw);
  void Disarm();
  bool armed() const { return armed_.load(std::memory_order_acquire); }

  bool CreateVulkanInstance(const VkInstanceCreateInfo* create_info,
                            const VkAllocationCallbacks* allocator,
                            VkInstance* instance, VkResult* result);
  bool CreateVulkanDevice(VkPhysicalDevice physical_device,
                          const VkDeviceCreateInfo* create_info,
                          const VkAllocationCallbacks* allocator,
                          VkDevice* device, VkResult* result);
  void NoteDeviceDestroyed(VkDevice device);
  void NoteInstanceDestroyed(VkInstance instance);
  void NoteQueue(VkDevice device, VkQueue queue, std::uint32_t family,
                 std::uint32_t index);
  std::vector<std::uint32_t> DesktopQueueFamilies(VkDevice device) const;
  void RecordCommandPool(VkDevice device, VkCommandPool pool,
                         std::uint32_t family);
  void RecordCommandBuffers(VkDevice device, VkCommandPool pool,
                            std::uint32_t count,
                            const VkCommandBuffer* buffers);
  void ForgetCommandBuffers(std::uint32_t count,
                            const VkCommandBuffer* buffers);
  void ForgetCommandPool(VkCommandPool pool);
  void ResetCommandPool(VkCommandPool pool);
  void ResetCommandBuffer(VkCommandBuffer buffer);
  void NoteCommandBuffersSubmitted(VkQueue queue, std::uint32_t count,
                                   const VkCommandBuffer* buffers);
  VkImageLayout NormalizeDesktopBarrier(VkCommandBuffer command, VkImage image,
                                        std::uint32_t* source,
                                        std::uint32_t* destination,
                                        VkImageLayout* old_layout,
                                        VkImageLayout new_layout);

  bool WantsResourceRecords() const {
    return recording_.load(std::memory_order_acquire);
  }
  void RecordImage(VkDevice device, VkImage image,
                   const VkImageCreateInfo* info);
  void RecordImageView(VkImageView view, VkImage image);
  void RecordFramebuffer(VkFramebuffer framebuffer,
                         const VkFramebufferCreateInfo* info);
  void RecordRenderPass(VkRenderPass render_pass,
                        const VkRenderPassCreateInfo* info);
  void NoteDestroyImage(VkImage image);
  void NoteDestroyImageView(VkImageView view);
  void NoteDestroyFramebuffer(VkFramebuffer framebuffer);
  void NoteRenderPassBegin(VkCommandBuffer command_buffer,
                           const VkRenderPassBeginInfo* info);
  bool EyeBindingComplete() const {
    return eyes_bound_.load(std::memory_order_acquire);
  }

  void NoteHostPresent(VkQueue queue, VkDevice device);
  VkResult PrepareHostPresent(VkQueue queue, VkDevice device,
                              const VkPresentInfoKHR* info, VkSemaphore* ready);
  void RecordDesktopSwapchain(VkDevice device, VkSwapchainKHR swapchain,
                              const VkSwapchainCreateInfoKHR* info,
                              const VkImage* images, unsigned count,
                              bool converted_to_concurrent = false);
  VkResult MirrorDesktop(VkQueue queue, const VkPresentInfoKHR* info,
                         VkSemaphore* ready);

  ScriptedPoseSample PublishedHeadPose() const;
  bool RecommendedEyeExtent(std::uint32_t* width, std::uint32_t* height) const;
  void NotePoseApplied(void* owner, std::uint64_t frame);

  bool TakeControllerDelivery(ControllerDelivery* out);
  ControllerSnapshot ControllerSnapshotForFrame() const;
  void RequestControllerHaptics(int hand, float amplitude,
                                std::uint64_t duration_ns, float frequency_hz);

  void StopControllerHaptics(int hand);

  std::uint64_t submitted_frames() const {
    return submitted_frames_.load(std::memory_order_relaxed);
  }
  std::uint64_t skipped_frames() const {
    return skipped_frames_.load(std::memory_order_relaxed);
  }
  bool session_running() const {
    return session_running_.load(std::memory_order_relaxed);
  }
  std::string runtime_name() const;

 private:
  friend struct OpenXrBackendTestAccess;
  struct ImageRecord {
    VkImage image = VK_NULL_HANDLE;
    VkDevice device = VK_NULL_HANDLE;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    VkFormat format = VK_FORMAT_UNDEFINED;
    VkImageUsageFlags usage = 0;
    VkSampleCountFlagBits samples = VK_SAMPLE_COUNT_1_BIT;
    void* owner = nullptr;
    std::uint64_t order = 0;
  };
  struct EyeBinding {
    bool valid = false;
    std::uint64_t frame = 0;
    VkImage image = VK_NULL_HANDLE;
    VkFramebuffer framebuffer = VK_NULL_HANDLE;
    VkImageLayout final_layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    void* owner = nullptr;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    VkFormat format = VK_FORMAT_UNDEFINED;
  };
  struct EyeSwapchain {
    void* swapchain = nullptr;
    std::vector<VkImage> images;
    std::vector<std::uint32_t> gl_images;
    std::uint32_t acquired_index = 0;
    bool image_acquired = false;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    VkFormat format = VK_FORMAT_UNDEFINED;
  };

  bool InitializeSessionLocked(VkPhysicalDevice physical_device,
                               VkDevice device,
                               const VkDeviceCreateInfo* create_info,
                               std::string* error);
  XrActions actions_;
  bool actions_created_ = false;
  mutable std::mutex controller_mutex_;
  void SyncControllersLocked(std::uint64_t predicted_display_time);
  bool InitializeGlesSessionLocked(std::string *error);
  bool InitializeSessionResourcesLocked(std::string *error);
  bool CopyGlesEyesIntoSwapchains();
  bool EnsureXrInstanceLocked(std::string* error = nullptr);
  void DestroyXrInstanceLocked();
  void DisarmLocked();
  void* ResolveFunction(const char* name) const;
  void SetupDeviceAfterCreationLocked(VkPhysicalDevice physical_device,
                                      VkDevice device,
                                      const VkDeviceCreateInfo* create_info);
  void TeardownSessionLocked(const char* reason, bool preserve_device = false);
  void HandleSessionState(int state);
  void HandleReferenceSpaceChange(std::int64_t change_time);
  bool RecoverSessionLocked(std::uint64_t now_ns);
  bool RuntimeUsesGuestGpuLocked();
  void PollSessionEvents();
  bool SupportsPresentQueueLocked(VkQueue queue) const;
  VkQueue GraphicsQueueForPresentLocked(VkQueue present) const;
  bool unsupported_present_queue_logged_ = false;
  void InvalidateInFlightPose(const char* reason);
  void RunFrameCycle(VkQueue queue, VkDevice device);
  void BeginFrameLocked();
  void OpenFrameLocked(std::uint64_t display_time, std::uint64_t period,
                       bool should_render);
  void EndFrameLocked(VkQueue queue);
  void StartPacerLocked();
  void StopPacerLocked();
  void PublishFramePoseLocked();
  bool NoteHostPresentLocked(VkQueue queue, VkDevice device);
  bool CreateSwapchains(std::string* error);
  void MatchSwapchainFormatToEyesLocked();
  void DestroySwapchains();
  bool EnsureCopyResources(VkDevice device, std::uint32_t queue_family,
                           std::string* error);
  void DestroyCopyResources();
  bool CopyEyesIntoSwapchains(VkQueue queue);
  void RecordEyeCopiesLocked(VkCommandBuffer command, const VkImage source[2],
                             const VkImage destination[2]);
  void RecordFilteredEyesLocked(VkCommandBuffer command, bool smaa);
  struct AsyncSubmission {
    VkCommandBuffer command = VK_NULL_HANDLE;
    VkFence fence = VK_NULL_HANDLE;
    bool pending = false;
    std::uint64_t serial = 0;
    std::vector<VkImage> images;
  };
  struct MirrorReadback {
    AsyncSubmission* slot = nullptr;
    std::uint64_t serial = 0;
    std::uint64_t frame = 0;
    VkFormat format = VK_FORMAT_UNDEFINED;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
  };
  void PublishMirrorReadbackLocked();
  struct FxaaState {
    VkFormat target_format = VK_FORMAT_UNDEFINED;
    VkShaderModule vertex = VK_NULL_HANDLE;
    VkShaderModule fragment = VK_NULL_HANDLE;
    VkSampler sampler = VK_NULL_HANDLE;
    VkDescriptorSetLayout set_layout = VK_NULL_HANDLE;
    VkDescriptorPool pool = VK_NULL_HANDLE;
    VkDescriptorSet sets[2] = {};
    VkPipelineLayout layout = VK_NULL_HANDLE;
    VkRenderPass render_pass = VK_NULL_HANDLE;
    VkPipeline pipeline = VK_NULL_HANDLE;
    VkImage sources[2] = {};
    VkImageView source_views[2] = {};
    std::vector<VkImageView> target_views[2];
    std::vector<VkFramebuffer> framebuffers[2];
    bool failed = false;
  };
  enum class AntiAliasing { kOff, kFxaa, kSmaa };
  AntiAliasing AntiAliasingMode() const;
  bool PrepareFxaaLocked();
  bool CreateFxaaPipelineLocked(VkFormat target_format);
  bool CreateFullscreenPipelineLocked(VkShaderModule vertex,
                                      VkShaderModule fragment,
                                      VkPipelineLayout layout,
                                      VkRenderPass render_pass,
                                      VkPipeline* pipeline);
  void DestroyFxaaTargetsLocked();
  void ForgetFxaaSourceLocked(VkImage image);
  void DestroyFxaaLocked();
  struct SmaaPass {
    VkDescriptorSetLayout set_layout = VK_NULL_HANDLE;
    VkPipelineLayout layout = VK_NULL_HANDLE;
    VkRenderPass render_pass = VK_NULL_HANDLE;
    VkPipeline pipeline = VK_NULL_HANDLE;
    VkDescriptorSet sets[2] = {};
  };
  struct SmaaImage {
    VkImage image = VK_NULL_HANDLE;
    VkDeviceMemory memory = VK_NULL_HANDLE;
    VkImageView view = VK_NULL_HANDLE;
  };
  struct SmaaState {
    std::vector<VkShaderModule> modules;
    VkDescriptorPool pool = VK_NULL_HANDLE;
    SmaaPass edges, weights, blend;
    SmaaImage area, search;
    SmaaImage edge_images[2], weight_images[2];
    VkFramebuffer edge_framebuffers[2] = {};
    VkFramebuffer weight_framebuffers[2] = {};
    std::uint32_t width = 0, height = 0;
    VkFormat target_format = VK_FORMAT_UNDEFINED;
    VkImageView bound_sources[2] = {};
    bool failed = false;
  };
  bool PrepareSmaaLocked();
  bool CreateSmaaPipelinesLocked();
  bool CreateSmaaImageLocked(VkFormat format, std::uint32_t width,
                             std::uint32_t height, VkImageUsageFlags usage,
                             SmaaImage* out);
  bool UploadSmaaLookupLocked(SmaaImage* image, std::uint32_t width,
                              std::uint32_t height, const void* bytes,
                              std::size_t size);
  void DestroySmaaImageLocked(SmaaImage* image);
  void DestroySmaaTargetsLocked();
  void DestroySmaaLocked();
  AsyncSubmission* NextAsyncSubmissionLocked();
  VkResult SubmitAsyncLocked(VkQueue queue, AsyncSubmission* slot,
                             const VkSubmitInfo& submit);
  void WaitAsyncSubmissionsLocked(VkImage image);
  enum class PresentStep { kMirror, kPrepare };
  VkSemaphore PresentReadySemaphoreLocked(VkSwapchainKHR swapchain,
                                          std::uint32_t image_index,
                                          PresentStep step);
  void DestroyRetiredSemaphoresLocked();
  void UpdateVirtualKeyboardLocked();
  bool PrepareVirtualKeyboardLayerLocked(VkQueue queue);
  bool UploadVirtualKeyboardVulkan(VkQueue queue, VkImage image);
  void DestroyVirtualKeyboardStaging();
  void DestroyVirtualKeyboardResources();
  bool CaptureEyeEvidence(VkQueue queue, int eye);
  ScriptedPoseSample ComputeScriptedPose(std::uint64_t frame) const;
  void EnsureMirrorForExtent(std::uint32_t width, std::uint32_t height);
  MirrorVkProcs MirrorProcs() const;

  VrGraphicsApi graphics_api_ = VrGraphicsApi::kVulkan;
  GlesTransport *gles_ = nullptr;
  std::uint64_t gl_min_version_ = 0;
  std::uint64_t gl_max_version_ = 0;

  std::mutex frame_mutex_;
  mutable std::mutex mutex_;
  std::unique_lock<std::mutex>* state_lock_ = nullptr;
  std::atomic<bool> armed_{false};
  std::atomic<bool> recording_{false};
  std::atomic<bool> eyes_bound_{false};
  std::atomic<bool> session_running_{false};
  std::atomic<std::uint64_t> submitted_frames_{0};
  std::atomic<std::uint64_t> skipped_frames_{0};

  void* xr_instance_ = nullptr;
  std::uint64_t xr_system_ = 0;
  void* xr_session_ = nullptr;
  void* xr_local_space_ = nullptr;
  void* xr_view_space_ = nullptr;
  void* xr_stage_space_ = nullptr;
  std::uint32_t xr_eye_width_[2] = {};
  std::uint32_t xr_eye_height_[2] = {};
  EyeSwapchain eye_swapchains_[2];
  VirtualKeyboard keyboard_;
  std::unique_ptr<VirtualKeyboardRasterizer> keyboard_raster_;
  EyeSwapchain keyboard_swapchain_;
  bool keyboard_swapchain_failed_ = false;
  bool keyboard_image_ready_ = false;
  std::uint64_t keyboard_uploaded_revision_ = 0;
  bool keyboard_armed_ = true;
  pose::Pose keyboard_head_{};
  bool keyboard_head_valid_ = false;
  std::future<EmojiCatalog> keyboard_emoji_;
  bool keyboard_setup_done_ = false;
  std::vector<std::uint8_t> keyboard_pixels_;
  VkBuffer keyboard_staging_ = VK_NULL_HANDLE;
  VkDeviceMemory keyboard_staging_memory_ = VK_NULL_HANDLE;
  void* keyboard_staging_mapped_ = nullptr;
  int xr_blend_mode_ = 0;
  std::string runtime_name_;
  bool xr_instance_used_ = false;
  std::vector<std::string> runtime_libraries_;
  std::string user_manifest_;
  std::string runtime_manifest_;

  VkInstance vk_instance_ = VK_NULL_HANDLE;
  VkDevice vk_device_ = VK_NULL_HANDLE;
  VkPhysicalDevice vk_physical_device_ = VK_NULL_HANDLE;
  std::uint32_t vk_queue_family_ = 0;
  VkQueue vk_graphics_queue_ = VK_NULL_HANDLE;
  std::vector<std::uint32_t> device_queue_families_;
  void* vk_loader_ = nullptr;
  struct VkProcs;
  VkProcs* vk_ = nullptr;

  VkCommandPool copy_pool_ = VK_NULL_HANDLE;
  VkCommandBuffer copy_command_ = VK_NULL_HANDLE;
  VkFence copy_fence_ = VK_NULL_HANDLE;
  static constexpr std::size_t kAsyncSubmissions = 6;
  std::array<AsyncSubmission, kAsyncSubmissions> async_{};
  std::size_t next_async_ = 0;
  MirrorReadback mirror_readback_{};
  FxaaState fxaa_{};
  SmaaState smaa_{};
  VkSemaphore mirror_ready_ = VK_NULL_HANDLE;
  std::vector<VkSemaphore> retired_semaphores_;
  std::unordered_map<VkFormat, VkFormatFeatureFlags> blit_features_;

  VrMirror mirror_;

  std::unordered_map<VkImage, ImageRecord> images_;
  struct DesktopSwapchain {
    VkExtent2D extent;
    VkFormat format;
    std::vector<VkImage> images;
    VkSharingMode sharing_mode = VK_SHARING_MODE_EXCLUSIVE;
    std::vector<std::uint32_t> families;
    bool converted_to_concurrent = false;
    std::vector<VkSemaphore> ready;
  };
  std::unordered_map<VkSwapchainKHR, DesktopSwapchain> desktop_swapchains_;
  std::unordered_map<VkImageView, VkImage> image_views_;
  std::unordered_map<VkFramebuffer, std::vector<VkImageView>> framebuffer_views_;
  std::unordered_map<VkFramebuffer, VkRenderPass> framebuffer_render_pass_;
  std::unordered_map<VkRenderPass, std::vector<VkImageLayout>> render_pass_final_layouts_;
  std::unordered_map<VkQueue, std::uint32_t> queue_families_;
  struct CommandRecord {
    VkCommandPool pool = VK_NULL_HANDLE;
    std::uint32_t family = UINT32_MAX;
    std::vector<std::pair<VkImage, std::uint64_t>> eye_images;
  };
  std::unordered_map<VkCommandPool, std::uint32_t> command_pool_families_;
  std::unordered_map<VkCommandBuffer, CommandRecord> command_records_;
  std::unordered_map<VkImage, VkQueue> eye_render_queues_;
  std::unordered_map<VkImage, std::uint64_t> eye_render_frames_;
  std::uint64_t image_order_ = 0;
  EyeBinding eyes_[2];

  bool frame_open_ = false;
  bool frame_should_render_ = false;
  bool visibility_lost_ = false;
  bool session_recovery_pending_ = false;
  std::uint64_t next_session_retry_ns_ = 0;
  std::uint32_t session_recovery_failures_ = 0;
  bool xr_instance_stale_ = false;
  bool present_sync_failure_logged_ = false;
  bool gles_attach_failed_ = false;
  std::vector<std::int64_t> xr_swapchain_formats_;
  VkFormat eye_swapchain_format_ = VK_FORMAT_UNDEFINED;
  VkFormat eye_format_checked_ = VK_FORMAT_UNDEFINED;
  std::uint64_t frame_display_time_ = 0;
  std::uint64_t frame_period_ = 0;
  std::uint64_t views_display_time_ = 0;
  std::thread pacer_;
  std::mutex pacer_mutex_;
  std::condition_variable pacer_cv_;
  bool pacer_stop_ = false;
  bool pacer_ready_ = false;
  std::int64_t pacer_result_ = 0;
  std::uint64_t pacer_display_time_ = 0;
  std::uint64_t pacer_period_ = 0;
  std::uint64_t pacer_wait_ns_ = 0;
  bool pacer_should_render_ = false;
  struct ViewState {
    float position[3];
    float orientation[4];
    float fov[4];
    bool valid;
  };
  ViewState frame_views_[2] = {};
  struct PoseStorage {
    float position[3] = {0.f, 0.f, 0.f};
    float orientation[4] = {0.f, 0.f, 0.f, 1.f};
  };
  PoseStorage frame_view_poses_[2];
  bool frame_views_valid_ = false;
  bool projection_rejection_logged_ = false;
  mutable ScriptedPoseSample published_pose_;
  std::uint64_t xr_frame_counter_ = 0;
  std::unordered_map<void*, std::uint64_t> applied_poses_;
};

OpenXrBackend* ActiveVrBackend();

std::vector<std::string> LoadedSharedObjects();
std::vector<std::string> SharedObjectsLoadedSince(
    const std::vector<std::string>& before);

class DeepBoundLibraries {
 public:
  explicit DeepBoundLibraries(const std::vector<std::string>& paths);
  ~DeepBoundLibraries();
  DeepBoundLibraries(const DeepBoundLibraries&) = delete;
  DeepBoundLibraries& operator=(const DeepBoundLibraries&) = delete;

 private:
  std::vector<void*> handles_;
};

}

#endif
