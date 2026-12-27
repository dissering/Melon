// Copyright 2026 dissering
// SPDX-License-Identifier: GPL-3.0-or-later

#include "runtime/roblox_global_settings.h"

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

}

std::filesystem::path RobloxGlobalSettingsFile(
    const std::filesystem::path& android_data_root) {
  return android_data_root / "files/appData/GlobalBasicSettings_13.xml";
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
