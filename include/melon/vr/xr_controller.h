#ifndef MELON_VR_XR_CONTROLLER_H_
#define MELON_VR_XR_CONTROLLER_H_

#include "melon/vr/xr_controller_abi.h"
#include <array>
#include <cstdint>
#include <deque>
#include <mutex>
#include <string>
#include <vector>

namespace melon::vr {

struct VrHandPose {
  float grip_position[3] = {0.f, 0.f, 0.f};
  float grip_orientation[4] = {0.f, 0.f, 0.f, 1.f};
  float aim_position[3] = {0.f, 0.f, 0.f};
  float aim_orientation[4] = {0.f, 0.f, 0.f, 1.f};
  bool grip_valid = false;
  bool aim_valid = false;
};

enum class ControllerButton {
  kTrigger,
  kSqueeze,
  kThumbstick,
  kFaceNorth,
  kFaceSouth,
  kFaceEast,
  kFaceWest,
  kMenu,
  kCount,
};

enum class ControllerTouch {
  kTrigger,
  kThumbstick,
  kThumbrest,
  kA,
  kB,
  kX,
  kY,
  kCount
};

enum class ControllerAxis {
  kTrigger,
  kSqueeze,
  kThumbstickX,
  kThumbstickY,
  kCount,
};

struct AnalogClickThresholds {
  float press = 0.75f;
  float release = 0.6f;
};

struct ControllerHandState {
  bool connected = false;
  bool pose_valid = false;
  std::array<bool, static_cast<std::size_t>(ControllerTouch::kCount)> touches{};
  std::array<bool, static_cast<std::size_t>(ControllerTouch::kCount)>
      touch_active{};
  std::array<bool, static_cast<std::size_t>(ControllerButton::kCount)>
      buttons{};
  std::array<float, static_cast<std::size_t>(ControllerAxis::kCount)> axes{};
  std::string profile;
};

struct ControllerSnapshot {
  ControllerHandState hands[2];
  std::uint64_t frame = 0;
  std::uint64_t session_generation = 0;
};

class ControllerStateBuilder {
public:
  explicit ControllerStateBuilder(AnalogClickThresholds thresholds = {});

  void SetTouch(int hand, ControllerTouch touch, bool value, bool active);
  void SetButton(int hand, ControllerButton button, bool value, bool active);
  void SetAxis(int hand, ControllerAxis axis, float value, bool active);
  void SetConnected(int hand, bool connected);
  void SetProfile(int hand, std::string profile);
  void SetPoseValid(int hand, bool valid);

  struct Edge {
    int hand = 0;
    ControllerButton button = ControllerButton::kTrigger;
    bool pressed = false;
  };
  ControllerSnapshot Publish(std::uint64_t frame, std::uint64_t generation,
                             std::vector<Edge> *edges);

  void ReleaseAll(std::uint64_t frame, std::uint64_t generation,
                  std::vector<Edge> *edges);

  bool AnalogClick(int hand, ControllerAxis axis);

  const ControllerSnapshot &snapshot() const { return snapshot_; }

private:
  AnalogClickThresholds thresholds_;
  ControllerSnapshot snapshot_;
  std::array<
      std::array<bool, static_cast<std::size_t>(ControllerButton::kCount)>, 2>
      published_buttons_{};
  std::array<bool, 4> analog_latch_{};
  bool have_published_ = false;
};

int32_t ControllerButtonToAndroidKey(int hand, ControllerButton button);
int32_t ControllerAxisToAndroidAxis(int hand, ControllerAxis axis);
int32_t ControllerAxisComponentCount(ControllerAxis axis);

int32_t ControllerButtonToSdlOrdinal(int hand, ControllerButton button);
int32_t ControllerAxisToSdlOrdinal(int hand, ControllerAxis axis);

struct ControllerDelivery {
  std::uint64_t session_generation = 0;
  bool button_levels[2][static_cast<std::size_t>(ControllerButton::kCount)] =
      {};
  bool connected[2] = {false, false};
  bool connection_changed[2] = {false, false};
  struct ButtonEdge {
    int hand = 0;
    ControllerButton button = ControllerButton::kTrigger;
    bool pressed = false;
  };
  std::vector<ButtonEdge> edges;
  float axes[6] = {0.f, 0.f, 0.f, 0.f, 0.f, 0.f};
  bool axes_valid[2] = {false, false};
  bool resync = false;
  std::uint64_t frame = 0;

  static constexpr std::size_t kMaxEdges = 64;
};

bool EncodeNativeControllerChannels(const ControllerSnapshot &snapshot,
                                    float (&channels)[28]);

void EncodeControllerDelivery(const ControllerDelivery &delivery,
                              MelonVrControllerDelivery *out);

void KeepMenuOnly(ControllerDelivery *delivery);

class ControllerDeliveryQueue {
public:
  static constexpr std::size_t kCapacity = 8;

  void Push(ControllerDelivery delivery);
  bool Pop(ControllerDelivery *out);
  std::size_t size() const;
  bool overflowed() const { return overflowed_; }
  std::uint64_t dropped_frames() const { return dropped_frames_; }
  void Clear();

private:
  mutable std::mutex mutex_;
  std::deque<ControllerDelivery> queue_;
  bool overflowed_ = false;
  std::uint64_t dropped_frames_ = 0;
};

}

#endif
