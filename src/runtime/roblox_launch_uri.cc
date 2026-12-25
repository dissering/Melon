// SPDX-License-Identifier: Apache-2.0

// Roblox launch URI parsing (roblox:// modern and roblox-player://
// classic protocols, PlaceLauncher URL validation, join-selector
// rules, WebView launchGame conversion) lives in the Rust
// experience-launch crate (crates/experience-launch); this file is
// the thin C++ wrapper behind the unchanged header API. Follow-user
// place resolution stays a callback to the presence resolver.
#include "runtime/roblox_launch_uri.h"

#include <cstdint>
#include <cstring>
#include <string>

#include <nlohmann/json.hpp>

#include "runtime/roblox_presence_resolver.h"
#include "runtime/status_factories.h"

extern "C" {
char* melon_exp_parse_launch_uri(const char* uri, size_t resolve_addr,
                                 void* resolve_ctx);
char* melon_exp_parse_webview_launch_game(const char* command,
                                          size_t resolve_addr,
                                          void* resolve_ctx);
void melon_exp_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

std::string TakeExpString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_exp_free_string(text);
  return result;
}

template <typename Function>
size_t ExpAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

RobloxExperienceLaunchRequest RequestFromJson(const nlohmann::json& blob) {
  RobloxExperienceLaunchRequest request;
  if (!blob.is_object()) return request;
  request.place_id = blob.value("place_id", int64_t{0});
  request.user_id = blob.value("user_id", int64_t{0});
  request.conversation_id = blob.value("conversation_id", int64_t{0});
  request.referred_by_player_id =
      blob.value("referred_by_player_id", int64_t{0});
  request.game_instance_id = blob.value("game_instance_id", std::string());
  request.reserved_server_access_code =
      blob.value("reserved_server_access_code", std::string());
  request.call_id = blob.value("call_id", std::string());
  request.referral_page = blob.value("referral_page", std::string());
  request.access_code = blob.value("access_code", std::string());
  request.link_code = blob.value("link_code", std::string());
  request.launch_data = blob.value("launch_data", std::string());
  request.event_id = blob.value("event_id", std::string());
  request.game_join_context = blob.value("game_join_context", std::string());
  request.join_attempt_id = blob.value("join_attempt_id", std::string());
  request.join_attempt_origin =
      blob.value("join_attempt_origin", std::string());
  request.iso_context = blob.value("iso_context", std::string());
  request.game_id_to_exclude = blob.value("game_id_to_exclude", std::string());
  request.canonical_json = blob.value("canonical_json", std::string());
  return request;
}

extern "C" char* ExpResolveFollowUserTrampoline(int64_t user_id,
                                                void* /*ctx*/) {
  ResolvedFollowUserPlace resolved;
  const Status status =
      ResolveFollowUserPlace(user_id, ReadStoredRoblosecurityCookie(), &resolved);
  const nlohmann::json doc = {{"code", static_cast<int>(status.code())},
                              {"error", status.message()},
                              {"place_id", resolved.place_id},
                              {"game_instance_id", resolved.game_instance_id}};
  return strdup(doc.dump().c_str());
}

Status ExpOutcome(const std::string& contents,
                  RobloxExperienceLaunchRequest* request) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    return Invalid("Roblox launch URI parse failed");
  }
  const int code = blob.value("code", 1);
  if (code == 0) {
    if (request != nullptr) {
      *request = RequestFromJson(
          blob.value("request", nlohmann::json::object()));
    }
    return Status::Ok();
  }
  return Status::Error(static_cast<StatusCode>(code),
                       blob.value("error", std::string()));
}

}  // namespace

Status ParseRobloxLaunchUri(std::string_view uri,
                            RobloxExperienceLaunchRequest* request) {
  if (request == nullptr) {
    return Invalid("Roblox launch output is null");
  }
  *request = {};
  const std::string owned(uri);
  return ExpOutcome(
      TakeExpString(melon_exp_parse_launch_uri(
          owned.c_str(), ExpAddressOf(&ExpResolveFollowUserTrampoline),
          nullptr)),
      request);
}

Status ParseRobloxWebViewLaunchGame(std::string_view command,
                                    RobloxExperienceLaunchRequest* request) {
  if (request == nullptr) {
    return Invalid("Roblox launchGame output is null");
  }
  *request = {};
  const std::string owned(command);
  const Status status = ExpOutcome(
      TakeExpString(melon_exp_parse_webview_launch_game(
          owned.c_str(), ExpAddressOf(&ExpResolveFollowUserTrampoline),
          nullptr)),
      request);
  if (!status.ok()) {
    *request = {};
  }
  return status;
}

}  // namespace runtime
}  // namespace melon
