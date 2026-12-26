#ifndef MELON_RUNTIME_ROBLOX_WINDOW_INPUT_RUNTIME_H_
#define MELON_RUNTIME_ROBLOX_WINDOW_INPUT_RUNTIME_H_

#include <memory>

#include "melon/platform/sdl_gamepad_manager.h"
#include "melon/platform/text_clipboard.h"
#include "melon/status.h"
#include "runtime/roblox_input_native_adapter.h"
#include "runtime/roblox_text_surface_overlay.h"
#include "runtime/roblox_xr_controller_input.h"

namespace melon {
namespace window {
struct MouseLock;
}
namespace runtime {

class RobloxWindowInputRuntime final {
 public:
  RobloxWindowInputRuntime(JniEnvironmentProvider environment,
                           RobloxInputSymbols symbols);
  ~RobloxWindowInputRuntime();

  RobloxWindowInputRuntime(const RobloxWindowInputRuntime&) = delete;
  RobloxWindowInputRuntime& operator=(const RobloxWindowInputRuntime&) = delete;

  Status Initialize();
  Status Shutdown();
  Status BeginTextFocusSession(RobloxTextFocusSession session);
  Status EndTextFocusSession(int64_t textbox_handle, uint64_t generation,
                             bool notify_native);
  Status ReplaceFocusedTextFromEngine(uint64_t generation,
                                      std::string authoritative_utf8);
  Status QueryCurrentTextBoxInfo(RobloxNativeTextBoxInfoQueryResult* result);
  Status UpdateTextFocusProperties(uint64_t generation,
                                   const RobloxTextFocusProperties& properties);
  void InjectPlatformEvent(const platform::PlatformEvent& event);
  RobloxInputSnapshot Snapshot() const;
  void SetRawMouseEnabled(bool enabled);
  void SetGamepadStickDeadzone(float fraction);

  void DrainXrControllers();
  void RequestXrControllerHaptics(int hand, float amplitude,
                                  std::uint64_t duration_ns, float frequency_hz);
  void StopXrControllerHaptics(int hand);

 private:
  static void PlatformEventCallback(void* context,
                                    const platform::PlatformEvent& event);
  static bool MouseLockQueryCallback(void* context, window::MouseLock* lock);
  static void GamepadEventCallback(void* context,
                                   const platform::PlatformEvent& event);
  static void XrControllerEventCallback(void* context,
                                        const platform::PlatformEvent& event);

  RobloxTextSurfaceOverlay text_surface_overlay_;
  std::unique_ptr<platform::TextClipboard> text_clipboard_;
  RobloxInputRuntime runtime_;
  platform::SdlGamepadManager gamepads_;
  RobloxXrControllerInput xr_controllers_;
  bool xr_controllers_initialized_ = false;
  bool observer_registered_ = false;
  bool mouse_lock_query_registered_ = false;
  bool initialized_ = false;
};

}
}

#endif
