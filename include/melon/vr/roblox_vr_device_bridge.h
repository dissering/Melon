#ifndef MELON_VR_ROBLOX_VR_DEVICE_BRIDGE_H_
#define MELON_VR_ROBLOX_VR_DEVICE_BRIDGE_H_

#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>
#include <string>
#include <string_view>

#include "compat/build_profile.h"
#include "melon/status.h"

namespace melon::vr {
namespace internal {
struct VrBridgeTestAccess;
struct VrAddresses;
}

Status CheckRobloxVrSupport(const std::string& library_path);

class RobloxVrDeviceBridge final {
public:
  using StateGetterFn = void *(*)(void *result_buffer, void *device_object);
  using EyeGetterFn = void *(*)(void *device_object, int eye_index);
  using EyeInitializerFn = void (*)(void *device_object, void *graphics_device);

  RobloxVrDeviceBridge();
  ~RobloxVrDeviceBridge();

  RobloxVrDeviceBridge(const RobloxVrDeviceBridge &) = delete;
  RobloxVrDeviceBridge &operator=(const RobloxVrDeviceBridge &) = delete;

  Status Install(const compat::BuildProfile &profile);

  Status Activate(std::uintptr_t image_base);

  void Shutdown();

  bool installed() const { return installed_; }
  bool active() const { return active_.load(std::memory_order_acquire); }

  void NoteHostPresent();

  void OnHapticsCall(void* device_object, int hand, float amplitude);
  void OnSetMotorCall(int hand, float amplitude);
  void OnPointerFrameCall(void* result, void* service);
  void OnStateGetterCall(void *result_buffer, void *device_object);
  void OnEyeGetterCall(void *device_object, int eye_index, void *framebuffer);

  StateGetterFn original_state_getter() const {
    return original_state_getter_.load(std::memory_order_acquire);
  }
  EyeGetterFn original_eye_getter() const {
    return original_eye_getter_.load(std::memory_order_acquire);
  }

  std::uintptr_t image_base() const {
    return image_base_.load(std::memory_order_acquire);
  }
  int captured_device_count() const;
  int initialized_device_count() const;
  std::uint64_t present_count() const {
    return present_count_.load(std::memory_order_relaxed);
  }
  std::uint64_t eye_getter_call_count(int eye_index) const;

private:
  friend struct internal::VrBridgeTestAccess;
  static constexpr std::uint64_t kEyeGetterSummaryInterval = 600;
  bool ValidateObjectHeader(void *self) const;
  void *ValidatedGraphicsDevice(void *self) const;
  void TryInitializeEyes(void *self);
  bool RestoreVtableLocked();

  mutable std::mutex mutex_;
  std::unique_ptr<internal::VrAddresses> addresses_;
  bool installed_ = false;
  std::atomic<bool> active_{false};
  std::atomic<std::uintptr_t> image_base_{0};
  std::atomic<std::uintptr_t> image_size_{0};
  std::uintptr_t *vtable_ = nullptr;
  std::uintptr_t original_haptic_slot_ = 0;
  std::uintptr_t original_state_slot_ = 0;
  std::uintptr_t original_eye_slot_ = 0;
  std::atomic<StateGetterFn> original_state_getter_{nullptr};
  std::atomic<EyeGetterFn> original_eye_getter_{nullptr};
  std::atomic<std::uint64_t> present_thread_{0};
  std::atomic<std::uint64_t> present_count_{0};
  std::atomic<bool> flag_warning_logged_{false};
  std::atomic<int> captured_count_{0};
  std::atomic<int> initialized_count_{0};
  mutable std::atomic<std::uint64_t> eye_call_totals_[2] = {};
};

Status NotifyRobloxVrImageLoaded(std::uintptr_t image_base);

}

#endif
