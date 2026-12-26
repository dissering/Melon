#ifndef MELON_RUNTIME_ROBLOX_XR_CONTROLLER_INPUT_H_
#define MELON_RUNTIME_ROBLOX_XR_CONTROLLER_INPUT_H_

#include <cstdint>

#include "melon/platform/platform_runtime.h"
#include "melon/status.h"
#include "melon/vr/xr_controller_abi.h"

namespace melon {
namespace runtime {

class RobloxXrControllerInput final {
public:
  using EventSink = void (*)(void *context,
                             const platform::PlatformEvent &event);

  static constexpr std::int64_t kInstanceLeft =
      static_cast<std::int64_t>(0x7FFFFFFFFFFFFFF0LL);

  RobloxXrControllerInput() = default;
  ~RobloxXrControllerInput() = default;
  RobloxXrControllerInput(const RobloxXrControllerInput &) = delete;
  RobloxXrControllerInput &operator=(const RobloxXrControllerInput &) = delete;

  bool Initialize(EventSink sink, void *context);
  bool InitializeWithAbi(EventSink sink, void *context,
                         MelonVrControllerPopFn pop,
                         MelonVrControllerHapticsFn haptics,
                         MelonVrControllerStopHapticsFn stop_haptics);
  void Shutdown();
  bool active() const { return pop_ != nullptr; }

  void Drain();
  void ResendState() { force_resync_ = true; }

  void RequestHaptics(int hand, float amplitude, std::uint64_t duration_ns,
                      float frequency_hz);
  void StopHaptics(int hand);

  bool connected() const { return connected_; }
  std::uint64_t delivered_events() const { return delivered_events_; }
  std::uint64_t resyncs() const { return resyncs_; }

private:
  static constexpr int kMaxDrainPerPump = 4;
  void EmitConnection(bool connected);
  void EmitButton(int sdl_button, bool pressed);
  void EmitAxis(int sdl_axis, std::int16_t value);

  void *context_ = nullptr;
  EventSink sink_ = nullptr;
  void *pop_ = nullptr;
  void *haptics_ = nullptr;
  void *stop_haptics_ = nullptr;
  bool force_resync_ = false;
  std::uint64_t generation_ = 0;
  bool connected_ = false;
  bool initialized_ = false;
  std::uint64_t delivered_events_ = 0;
  std::uint64_t resyncs_ = 0;
  bool last_buttons_[16] = {};
};

}
}

#endif
