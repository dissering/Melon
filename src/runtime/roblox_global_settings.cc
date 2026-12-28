// Copyright 2026 dissering
// SPDX-License-Identifier: GPL-3.0-or-later

#include "runtime/roblox_global_settings.h"

#include <cstdlib>
#include <fstream>
#include <iterator>

#define JSON_NOEXCEPTION 1
#include <nlohmann/json.hpp>

extern "C" {
char* melon_gs_read(const char* root);
char* melon_gs_write(const char* root, const char* updates_json);
void melon_gs_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

std::string TakeGsString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_gs_free_string(text);
  return result;
}

nlohmann::json GsBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

std::string ReadFileBytes(const std::filesystem::path& path) {
  std::ifstream input(path, std::ios::binary);
  if (!input) return {};
  return std::string(std::istreambuf_iterator<char>(input),
                      std::istreambuf_iterator<char>());
}

bool SameFileContents(const std::filesystem::path& left,
                       const std::filesystem::path& right) {
  return ReadFileBytes(left) == ReadFileBytes(right);
}

bool CopySettingsFile(const std::filesystem::path& source,
                       const std::filesystem::path& destination) {
  std::error_code error;
  std::filesystem::create_directories(destination.parent_path(), error);
  if (error) return false;
  std::filesystem::copy_file(source, destination,
                              std::filesystem::copy_options::overwrite_existing,
                              error);
  return !error;
}

std::filesystem::path DefaultDataRootFromEnvironment() {
  const char* configured = std::getenv(kDefaultDataRootVariable);
  if (configured == nullptr || configured[0] == '\0') return {};
  const std::filesystem::path root(configured);
  if (!root.is_absolute()) return {};
  return root;
}

std::filesystem::path NewestGlobalSettingsFile(
    const std::filesystem::path& canonical,
    const std::filesystem::path& current,
    const std::filesystem::path& state_root) {
  std::filesystem::path newest;
  std::filesystem::file_time_type newest_time{};
  bool has_newest = false;
  const auto consider = [&](const std::filesystem::path& candidate) {
    std::error_code error;
    if (!std::filesystem::is_regular_file(candidate, error) || error) return;
    const auto time = std::filesystem::last_write_time(candidate, error);
    if (error) return;
    if (!has_newest || time > newest_time) {
      has_newest = true;
      newest_time = time;
      newest = candidate;
    }
  };
  consider(canonical);
  consider(current);
  std::error_code error;
  std::filesystem::directory_iterator it(state_root / "instances", error);
  const std::filesystem::directory_iterator end;
  while (!error && it != end) {
    if (it->is_directory(error) && !error) {
      consider(it->path() /
               "data/melon/android/data/files/appData/"
               "GlobalBasicSettings_13.xml");
    }
    error.clear();
    it.increment(error);
  }
  return newest;
}

}

std::filesystem::path RobloxGlobalSettingsFile(
    const std::filesystem::path& android_data_root) {
  return android_data_root / "files/appData/GlobalBasicSettings_13.xml";
}

std::filesystem::path DefaultRobloxGlobalSettingsFile(
    const std::filesystem::path& data_root) {
  return data_root / "android/data/files/appData/GlobalBasicSettings_13.xml";
}

void SyncRobloxGlobalSettingsForLaunch(
    const std::filesystem::path& state_root,
    const std::filesystem::path& android_data_root) {
  if (android_data_root.empty()) return;
  std::filesystem::path default_data_root = DefaultDataRootFromEnvironment();
  if (default_data_root.empty()) {
    default_data_root = android_data_root.parent_path().parent_path();
  }
  if (default_data_root.empty()) return;
  const std::filesystem::path current = RobloxGlobalSettingsFile(android_data_root);
  const std::filesystem::path canonical =
      DefaultRobloxGlobalSettingsFile(default_data_root);
  const std::filesystem::path newest =
      NewestGlobalSettingsFile(canonical, current, state_root);
  if (newest.empty()) return;
  if (newest != canonical && !SameFileContents(newest, canonical)) {
    (void)CopySettingsFile(newest, canonical);
  }
  if (newest != current && !SameFileContents(newest, current)) {
    (void)CopySettingsFile(newest, current);
  }
}

void PublishRobloxGlobalSettings(
    const std::filesystem::path& android_data_root) {
  const std::filesystem::path default_data_root =
      DefaultDataRootFromEnvironment();
  if (default_data_root.empty() || android_data_root.empty()) return;
  const std::filesystem::path current = RobloxGlobalSettingsFile(android_data_root);
  const std::filesystem::path canonical =
      DefaultRobloxGlobalSettingsFile(default_data_root);
  if (current == canonical) return;
  std::error_code error;
  if (!std::filesystem::is_regular_file(current, error)) return;
  error.clear();
  if (std::filesystem::is_regular_file(canonical, error)) {
    if (SameFileContents(current, canonical)) return;
    const auto current_time = std::filesystem::last_write_time(current, error);
    if (error) return;
    const auto canonical_time =
        std::filesystem::last_write_time(canonical, error);
    if (error) return;
    if (current_time < canonical_time) return;
  }
  (void)CopySettingsFile(current, canonical);
}

RobloxGlobalSettings ReadRobloxGlobalSettings(
    const std::filesystem::path& android_data_root, std::string* error) {
  RobloxGlobalSettings settings;
  if (error != nullptr) error->clear();
  if (android_data_root.empty()) return settings;
  const std::string root = android_data_root.string();
  const nlohmann::json blob =
      GsBlob(TakeGsString(melon_gs_read(root.c_str())));
  if (error != nullptr) {
    *error = blob.value("error", std::string());
  }
  const auto found = blob.find("settings");
  if (found == blob.end() || !found->is_object()) return settings;
  for (const auto& entry : found->items()) {
    if (!entry.value().is_object()) continue;
    settings[entry.key()] = {
        entry.value().value("type", std::string()),
        entry.value().value("value", std::string()),
    };
  }
  return settings;
}

bool WriteRobloxGlobalSettings(
    const std::filesystem::path& android_data_root,
    const std::vector<RobloxGlobalSettingUpdate>& updates, bool* changed,
    std::string* error) {
  if (changed != nullptr) *changed = false;
  if (error != nullptr) error->clear();
  if (android_data_root.empty()) {
    if (error != nullptr) *error = "Roblox settings location is unknown";
    return false;
  }
  nlohmann::json list = nlohmann::json::array();
  for (const RobloxGlobalSettingUpdate& update : updates) {
    list.push_back({{"name", update.name},
                     {"type", update.type},
                     {"value", update.value}});
  }
  const std::string root = android_data_root.string();
  const std::string request = list.dump();
  const nlohmann::json blob = GsBlob(
      TakeGsString(melon_gs_write(root.c_str(), request.c_str())));
  const std::string message = blob.value("error", std::string());
  if (!message.empty()) {
    if (error != nullptr) *error = message;
    return false;
  }
  if (changed != nullptr) *changed = blob.value("changed", false);
  return true;
}

}
}
