#ifndef MELON_VR_XR_ACTIONS_H_
#define MELON_VR_XR_ACTIONS_H_

#include <cstdint>
#include <string>

#include "melon/status.h"
#include "melon/vr/vr_pose_math.h"
#include "melon/vr/xr_controller.h"

namespace melon::vr {

class XrActions final {
public:
  XrActions() = default;
  ~XrActions();
  XrActions(const XrActions &) = delete;
  XrActions &operator=(const XrActions &) = delete;

  Status Create(void *xr_instance);

  Status Attach(void *xr_instance, void *xr_session, void *xr_local_space);

  void Detach();
  void Destroy();

  bool attached() const { return attached_; }

  bool Sync(void *xr_session, std::uint64_t predicted_display_time,
            std::uint64_t frame, std::uint64_t session_generation);

  const ControllerSnapshot &snapshot() const { return snapshot_; }
  const VrHandPose &hand(int index) const { return hands_[index & 1]; }

  bool TakeDelivery(ControllerDelivery *out);

  void RequestHaptics(int hand, float amplitude, std::uint64_t duration_ns,
                      float frequency_hz);

  void StopHaptics(int hand);

  std::string ActiveProfile(int hand) const;

  void NoteProfileChanged();

  void ResetInput();

private:
  struct Impl;
  Impl *impl_ = nullptr;
  bool created_ = false;
  bool attached_ = false;
  ControllerStateBuilder builder_;
  ControllerSnapshot snapshot_;
  VrHandPose hands_[2];
  ControllerDeliveryQueue delivery_queue_;
  std::uint64_t session_generation_ = 0;
  bool last_delivered_connected_[2] = {false, false};
};

}

#endif
