// SPDX-License-Identifier: Apache-2.0

// Discord Desktop RPC (IPC socket framing, handshake, activity
// publishing with rate limiting, and place-metadata caching) lives in
// the Rust discord-rpc crate (crates/discord-rpc); this file is the
// thin C++ wrapper behind the unchanged header API. Place-metadata
// resolution stays a callback to the HTTPS-backed C++ implementation.
#include "runtime/discord_rpc.h"

#include <atomic>
#include <cstdint>
#include <cstring>
#include <string>

#include <nlohmann/json.hpp>

#include "runtime/place_metadata.h"

extern "C" {
void* melon_drpc_create(const char* config_json, size_t resolve_addr,
                        void* resolve_ctx);
char* melon_drpc_start(void* handle);
void melon_drpc_stop(void* handle);
void melon_drpc_destroy(void* handle);
void melon_drpc_reconfigure(void* handle, const char* config_json);
void melon_drpc_notify(void* handle, int phase, const char* request_json);
char* melon_drpc_build_activity(const char* input_json);
int melon_drpc_is_public_join(const char* request_json);
char* melon_drpc_build_join_url(const char* request_json);
void melon_drpc_free_string(char* text);
}

namespace melon::runtime {
namespace {

std::string TakeDrpcString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_drpc_free_string(text);
  return result;
}

template <typename Function>
size_t DrpcAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

nlohmann::json DrpcBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

nlohmann::json ConfigToJson(const DiscordRpcConfig& config) {
  return {{"enabled", config.enabled},
          {"show_place_name", config.show_place_name},
          {"show_elapsed_time", config.show_elapsed_time},
          {"join_enabled", config.join_enabled},
          {"public_servers_only", config.public_servers_only},
          {"join_button_label", config.join_button_label},
          {"application_id", config.application_id},
          {"text",
           {{"title", config.text.title},
            {"browsing", config.text.browsing},
            {"joining", config.text.joining},
            {"playing", config.text.playing},
            {"state", config.text.state},
            {"unknown_place", config.text.unknown_place}}},
          {"images",
           {{"large", config.images.large},
            {"large_text", config.images.large_text},
            {"small", config.images.small},
            {"small_text", config.images.small_text}}}};
}

nlohmann::json RequestToJson(const RobloxExperienceLaunchRequest& request) {
  return {{"place_id", request.place_id},
          {"game_instance_id", request.game_instance_id},
          {"reserved_server_access_code", request.reserved_server_access_code},
          {"access_code", request.access_code},
          {"link_code", request.link_code}};
}

extern "C" char* DrpcResolveTrampoline(int64_t place_id,
                                       const std::atomic<bool>* cancel,
                                       void* /*ctx*/) {
  const auto metadata = places::ResolvePlaceMetadata(place_id, cancel);
  const nlohmann::json doc = {{"name", metadata.name},
                              {"creator_name", metadata.creator_name},
                              {"icon_url", metadata.icon_url}};
  return strdup(doc.dump().c_str());
}

}  // namespace

bool IsPublicDiscordJoin(const RobloxExperienceLaunchRequest& request) {
  return melon_drpc_is_public_join(
             RequestToJson(request).dump().c_str()) != 0;
}

std::string BuildDiscordJoinUrl(const RobloxExperienceLaunchRequest& request) {
  return TakeDrpcString(
      melon_drpc_build_join_url(RequestToJson(request).dump().c_str()));
}

DiscordRpcActivity BuildDiscordRpcActivity(
    const DiscordRpcConfig& config, RobloxExperiencePresencePhase phase,
    const RobloxExperienceLaunchRequest* request, std::string place_name,
    int64_t session_started_at, std::string place_icon_url,
    std::string creator_name) {
  const nlohmann::json input = {
      {"config", ConfigToJson(config)},
      {"phase", static_cast<int>(phase)},
      {"request", request != nullptr ? RequestToJson(*request)
                                     : nlohmann::json(nullptr)},
      {"place_name", place_name},
      {"session_started_at", session_started_at},
      {"place_icon_url", place_icon_url},
      {"creator_name", creator_name}};
  const auto blob = DrpcBlob(
      TakeDrpcString(melon_drpc_build_activity(input.dump().c_str())));
  DiscordRpcActivity activity;
  activity.name = blob.value("name", std::string());
  activity.details = blob.value("details", std::string());
  activity.state = blob.value("state", std::string());
  if (blob.contains("start_timestamp") &&
      blob["start_timestamp"].is_number_integer()) {
    activity.start_timestamp = blob["start_timestamp"].get<int64_t>();
  } else if (blob.contains("start_timestamp") &&
             blob["start_timestamp"].is_number_unsigned()) {
    activity.start_timestamp =
        static_cast<int64_t>(blob["start_timestamp"].get<uint64_t>());
  }
  activity.large_image = blob.value("large_image", std::string());
  activity.large_text = blob.value("large_text", std::string());
  activity.small_image = blob.value("small_image", std::string());
  activity.small_text = blob.value("small_text", std::string());
  activity.button_label = blob.value("button_label", std::string());
  activity.button_url = blob.value("button_url", std::string());
  return activity;
}

class DiscordRpcSession::Impl final {
 public:
  explicit Impl(DiscordRpcConfig config)
      : handle_(melon_drpc_create(
            ConfigToJson(config).dump().c_str(),
            DrpcAddressOf(&DrpcResolveTrampoline), nullptr)) {}

  ~Impl() { melon_drpc_destroy(handle_); }

  bool Start(std::string* detail) {
    const auto blob =
        DrpcBlob(TakeDrpcString(melon_drpc_start(handle_)));
    if (detail != nullptr) *detail = blob.value("detail", std::string());
    return blob.value("ok", false);
  }

  void Stop() { melon_drpc_stop(handle_); }

  void Reconfigure(const DiscordRpcConfig& config) {
    melon_drpc_reconfigure(handle_, ConfigToJson(config).dump().c_str());
  }

  void Update(RobloxExperiencePresencePhase phase,
              const RobloxExperienceLaunchRequest* request) {
    std::string json;
    const char* pointer = nullptr;
    if (request != nullptr) {
      // Never pass access codes or canonical launch JSON to the worker.
      const nlohmann::json doc = {
          {"place_id", request->place_id},
          {"game_instance_id", request->game_instance_id},
          {"reserved_present", !request->reserved_server_access_code.empty()},
          {"access_present", !request->access_code.empty()},
          {"link_present", !request->link_code.empty()}};
      json = doc.dump();
      pointer = json.c_str();
    }
    melon_drpc_notify(handle_, static_cast<int>(phase), pointer);
  }

 private:
  void* handle_ = nullptr;
};

DiscordRpcSession::DiscordRpcSession(DiscordRpcConfig config)
    : impl_(std::make_unique<Impl>(std::move(config))) {}

DiscordRpcSession::~DiscordRpcSession() { Stop(); }

bool DiscordRpcSession::Start(std::string* detail) {
  return impl_->Start(detail);
}

void DiscordRpcSession::Stop() { impl_->Stop(); }

void DiscordRpcSession::Reconfigure(const DiscordRpcConfig& config) {
  impl_->Reconfigure(config);
}

RobloxExperiencePresenceObserver DiscordRpcSession::observer() {
  return {this, &DiscordRpcSession::Notify};
}

void DiscordRpcSession::Notify(void* context,
                               RobloxExperiencePresencePhase phase,
                               const RobloxExperienceLaunchRequest* request) {
  if (context != nullptr) {
    static_cast<DiscordRpcSession*>(context)->impl_->Update(phase, request);
  }
}

}  // namespace melon::runtime
