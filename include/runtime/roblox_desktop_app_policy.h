#ifndef MELON_RUNTIME_ROBLOX_DESKTOP_APP_POLICY_H_
#define MELON_RUNTIME_ROBLOX_DESKTOP_APP_POLICY_H_

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <string>
#include <string_view>
#include <vector>

namespace melon {
namespace runtime {

struct DesktopAppPolicyResult {
  bool app_storage_created = false;
  bool updated = false;
  std::size_t normalized_policy_count = 0;
  std::string policy_json;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

DesktopAppPolicyResult ApplyDesktopAppPolicy(
    const std::filesystem::path& app_storage_file,
    const std::filesystem::path& default_policy_file,
    std::int64_t authenticated_user_id, std::string_view theme_mode);

bool MergeDesktopAppPolicyClientSettingsOverride(std::string_view policy_json,
                                                 std::string_view base_json,
                                                 std::string* merged_json,
                                                 std::string* error);

bool MergeVrAppPolicyClientSettingsOverrides(
    bool enabled, bool spatial_toolbar, std::string_view client_settings_json,
    std::string_view fast_flags_json, std::string* merged_client_settings,
    std::string* merged_fast_flags, std::string* error);

struct OtaPatchSeed {
  std::string storage_name;
  std::filesystem::path builtin_config_file;
};

struct OtaPatchSeedResult {
  std::size_t seeded_count = 0;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

OtaPatchSeedResult SeedDownloadedOtaPatchConfigs(
    const std::filesystem::path& app_storage_file,
    const std::filesystem::path& patch_backup_directory,
    const std::vector<OtaPatchSeed>& patches);

std::size_t CountUnrecordedOtaPatches(
    const std::filesystem::path& app_storage_file,
    const std::filesystem::path& patch_backup_directory,
    const std::vector<OtaPatchSeed>& patches);

}
}

#endif
