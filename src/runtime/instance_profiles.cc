// SPDX-License-Identifier: Apache-2.0

// Instance/account discovery and creation for the launcher lives in the
// Rust instance-profiles crate (crates/instance-profiles); this file is
// the thin C++ wrapper behind the header API.
#include "runtime/instance_profiles.h"

#include <string>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_ip_list(const char* input_json);
char* melon_ip_prepare(const char* input_json);
char* melon_ip_select(const char* input_json);
char* melon_ip_share_payloads(const char* input_json);
char* melon_ip_parse_cookie(const char* text);
void melon_ip_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

std::string TakeIpString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_ip_free_string(text);
  return result;
}

nlohmann::json IpBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

std::string JsonString(const nlohmann::json& blob, const char* key) {
  if (!blob.is_object()) return {};
  const auto found = blob.find(key);
  if (found == blob.end() || !found->is_string()) return {};
  return found->get<std::string>();
}

InstanceProfile ProfileFromJson(const nlohmann::json& blob) {
  InstanceProfile profile;
  profile.name = JsonString(blob, "name");
  profile.is_default = blob.value("is_default", false);
  profile.record_dir = JsonString(blob, "record_dir");
  profile.data_root = JsonString(blob, "data_root");
  profile.config_root = JsonString(blob, "config_root");
  profile.auth_dir = JsonString(blob, "auth_dir");
  profile.running = blob.value("running", false);
  profile.pid = blob.value("pid", 0LL);
  profile.signed_in = blob.value("signed_in", false);
  profile.username = JsonString(blob, "username");
  profile.user_id = JsonString(blob, "user_id");
  const auto names = blob.find("instance_names");
  if (names != blob.end() && names->is_array()) {
    for (const auto& item : *names) {
      if (item.is_string()) profile.instance_names.push_back(item.get<std::string>());
    }
  }
  return profile;
}

nlohmann::json ProfileToJson(const InstanceProfile& profile) {
  return {{"name", profile.name},
          {"is_default", profile.is_default},
          {"record_dir", profile.record_dir},
          {"data_root", profile.data_root},
          {"config_root", profile.config_root},
          {"auth_dir", profile.auth_dir},
          {"running", profile.running},
          {"pid", profile.pid},
          {"signed_in", profile.signed_in},
          {"username", profile.username},
          {"user_id", profile.user_id}};
}

}  // namespace

std::string ParseRobloxCookieIdentity(const std::string& cookie,
                                      std::string* user_id) {
  const auto blob = IpBlob(TakeIpString(
      melon_ip_parse_cookie(cookie.c_str())));
  if (user_id != nullptr) *user_id = JsonString(blob, "user_id");
  return JsonString(blob, "username");
}

InstanceList ListMelonInstances(const std::string& state_root,
                                  const std::string& data_root,
                                  const std::string& config_root,
                                  const std::string& default_lock_file) {
  InstanceList result;
  const nlohmann::json input = {{"state_root", state_root},
                                  {"data_root", data_root},
                                  {"config_root", config_root},
                                  {"default_lock", default_lock_file}};
  const auto blob =
      IpBlob(TakeIpString(melon_ip_list(input.dump().c_str())));
  result.error = JsonString(blob, "error");
  result.selected = JsonString(blob, "selected");
  const auto found = blob.find("instances");
  if (found != blob.end() && found->is_array()) {
    for (const auto& item : *found) {
      result.instances.push_back(ProfileFromJson(item));
    }
  }
  const auto accounts = blob.find("accounts");
  if (accounts != blob.end() && accounts->is_array()) {
    for (const auto& item : *accounts) {
      result.accounts.push_back(ProfileFromJson(item));
    }
  }
  return result;
}

InstanceProfile PrepareMelonInstance(const std::string& state_root,
                                       const std::string& default_data_root,
                                       const InstanceProfile& source,
                                       const std::string& name,
                                       std::string* error) {
  const nlohmann::json input = {{"state_root", state_root},
                                  {"default_data_root", default_data_root},
                                  {"source", ProfileToJson(source)},
                                  {"name", name}};
  const auto blob =
      IpBlob(TakeIpString(melon_ip_prepare(input.dump().c_str())));
  if (error != nullptr) *error = JsonString(blob, "error");
  const auto found = blob.find("instance");
  if (found == blob.end() || !found->is_object()) return InstanceProfile{};
  return ProfileFromJson(*found);
}

std::vector<std::string> ShareMelonPayloads(const std::string& state_root,
                                            const std::string& default_data_root,
                                            std::string* error) {
  const nlohmann::json input = {{"state_root", state_root},
                                  {"default_data_root", default_data_root}};
  const auto blob = IpBlob(TakeIpString(
      melon_ip_share_payloads(input.dump().c_str())));
  if (error != nullptr) *error = JsonString(blob, "error");
  std::vector<std::string> shared;
  const auto found = blob.find("shared");
  if (found != blob.end() && found->is_array()) {
    for (const auto& item : *found) {
      if (item.is_string()) shared.push_back(item.get<std::string>());
    }
  }
  return shared;
}

bool SelectMelonInstance(const std::string& state_root, const std::string& name,
                          std::string* error) {
  const nlohmann::json input = {{"state_root", state_root}, {"name", name}};
  const auto blob =
      IpBlob(TakeIpString(melon_ip_select(input.dump().c_str())));
  const std::string message = JsonString(blob, "error");
  if (!message.empty()) {
    if (error != nullptr) *error = message;
    return false;
  }
  return true;
}

}  // namespace runtime
}  // namespace melon
