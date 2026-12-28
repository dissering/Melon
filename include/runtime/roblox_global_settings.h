#ifndef MELON_RUNTIME_ROBLOX_GLOBAL_SETTINGS_H_
#define MELON_RUNTIME_ROBLOX_GLOBAL_SETTINGS_H_

#include <filesystem>
#include <functional>
#include <map>
#include <string>
#include <vector>

namespace melon {
namespace runtime {

inline constexpr char kDefaultDataRootVariable[] = "MELON_DEFAULT_DATA_ROOT";

struct RobloxGlobalSetting {
  std::string type;
  std::string value;
};

using RobloxGlobalSettings =
    std::map<std::string, RobloxGlobalSetting, std::less<>>;

struct RobloxGlobalSettingUpdate {
  std::string name;
  std::string type;
  std::string value;
};

std::filesystem::path RobloxGlobalSettingsFile(
    const std::filesystem::path& android_data_root);

std::filesystem::path DefaultRobloxGlobalSettingsFile(
    const std::filesystem::path& data_root);

void SyncRobloxGlobalSettingsForLaunch(
    const std::filesystem::path& state_root,
    const std::filesystem::path& android_data_root);

void PublishRobloxGlobalSettings(
    const std::filesystem::path& android_data_root);

RobloxGlobalSettings ReadRobloxGlobalSettings(
    const std::filesystem::path& android_data_root, std::string* error);

bool WriteRobloxGlobalSettings(
    const std::filesystem::path& android_data_root,
    const std::vector<RobloxGlobalSettingUpdate>& updates, bool* changed,
    std::string* error);

}
}

#endif
