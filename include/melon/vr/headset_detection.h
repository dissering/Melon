#ifndef MELON_VR_HEADSET_DETECTION_H_
#define MELON_VR_HEADSET_DETECTION_H_

#include <chrono>
#include <string>

namespace melon::vr {

inline constexpr const char* kHeadsetProbeEnvironment =
    "MELON_VR_HEADSET_PROBE";

struct HeadsetDetection {
  bool headset = false;
  std::string reason;
};

HeadsetDetection DetectSteamVrHeadset(
    const std::string& self_executable,
    std::chrono::milliseconds timeout = std::chrono::seconds(5),
    const std::string& proc_root = "/proc");

int RunHeadsetProbeChild();

}

#endif
