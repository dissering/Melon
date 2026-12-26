#ifndef MELON_RUNTIME_FRAME_RATE_POLICY_H_
#define MELON_RUNTIME_FRAME_RATE_POLICY_H_

#include <filesystem>
#include <optional>
#include <string>
#include <string_view>

namespace melon {
namespace runtime {

inline constexpr int kMaximumSupportedRobloxSchedulerFps = 240;
inline constexpr int kUnlimitedRobloxFramerateCap = 9999;

enum class FrameRateLimitMode {
  kUnmanaged,
  kDisplay,
  kFixed,
  kUnlimited,
  kInvalid,
};

struct FrameRatePolicy {
  FrameRateLimitMode mode = FrameRateLimitMode::kUnmanaged;
  int fixed_fps = 0;

  bool valid() const { return mode != FrameRateLimitMode::kInvalid; }
};

FrameRatePolicy ParseFrameRatePolicy(std::string_view value);

bool MergeFrameRateClientSettingsOverrides(const FrameRatePolicy &policy,
                                           std::string_view base_json,
                                           std::string *merged_json,
                                           std::string *error);

std::optional<int> RobloxSettingsFramerateCap(const FrameRatePolicy &policy);

bool WriteRobloxQualityLevel(const std::filesystem::path &android_data_root,
                             int level, std::string *error);
bool WriteRobloxFramerateCap(const std::filesystem::path &android_data_root,
                             int fps, std::string *error);

bool WriteRobloxVrEnabled(const std::filesystem::path &android_data_root,
                          std::string *error);

std::string DescribeRobloxQualitySettings(
    const std::filesystem::path &android_data_root);

}
}

#endif
