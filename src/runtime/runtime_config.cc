// Modified by vii. See README credits.
// SPDX-License-Identifier: Apache-2.0

// RuntimeConfig construction from the environment (FromEnvironment and
// the proxy/deadzone/graphics-backend helpers) lives in the Rust
// runtime-config crate (crates/runtime-config); this file is the thin
// C++ wrapper behind the unchanged header API. Environment reads go
// through a callback trampoline so the variable list lives in Rust.
#include "runtime/runtime_config.h"

#include <cstdlib>
#include <cstring>
#include <string>

#include <nlohmann/json.hpp>

#ifndef MELON_DISCORD_APPLICATION_ID
#define MELON_DISCORD_APPLICATION_ID ""
#endif

extern "C" {
char* melon_rc_from_env(size_t get_addr, size_t free_addr, void* ctx,
                        const char* bundled_app_id);
int melon_rc_parse_deadzone(const char* value);
int melon_rc_graphics_backend(const char* value);
char* melon_rc_parse_proxy(const char* host, const char* port,
                           const char* scheme, const char* username,
                           const char* password);
char* melon_rc_build_proxy_url(const char* scheme, const char* host, int port,
                               const char* username, const char* password,
                               int include_credentials);
void melon_rc_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

extern "C" char* RcEnvGetTrampoline(const char* name, void* ctx) {
  const auto& environment = *static_cast<const Environment*>(ctx);
  const auto value = environment.Get(name != nullptr ? name : "");
  if (!value.has_value()) return nullptr;
  return strdup(value->c_str());
}

extern "C" void RcEnvFreeTrampoline(char* text, void* /*ctx*/) {
  std::free(text);
}

size_t AddressOf(bool free_fn) {
  size_t address = 0;
  if (free_fn) {
    auto function = &RcEnvFreeTrampoline;
    std::memcpy(&address, &function, sizeof(address));
  } else {
    auto function = &RcEnvGetTrampoline;
    std::memcpy(&address, &function, sizeof(address));
  }
  return address;
}

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_rc_free_string(text);
  return result;
}

FrameRatePolicy FrameRateFromJson(const nlohmann::json& json) {
  FrameRatePolicy policy;
  policy.mode = static_cast<FrameRateLimitMode>(json.value("mode", 0));
  policy.fixed_fps = json.value("fixed_fps", 0);
  return policy;
}

}  // namespace

std::optional<int> ParseControllerDeadzone(std::string_view value) {
  const std::string text(value);
  const int parsed = melon_rc_parse_deadzone(text.c_str());
  if (parsed < 0) return std::nullopt;
  return parsed;
}

std::optional<NetworkProxyConfig> ParseNetworkProxyConfig(
    std::string_view host, std::string_view port, std::string_view scheme,
    std::string_view username, std::string_view password) {
  const std::string host_text(host);
  const std::string port_text(port);
  const std::string scheme_text(scheme);
  const std::string username_text(username);
  const std::string password_text(password);
  char* raw = melon_rc_parse_proxy(host_text.c_str(), port_text.c_str(),
                                   scheme_text.c_str(), username_text.c_str(),
                                   password_text.c_str());
  if (raw == nullptr) return std::nullopt;
  const auto blob =
      nlohmann::json::parse(TakeString(raw), nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return std::nullopt;
  NetworkProxyConfig proxy;
  proxy.scheme = blob.value("scheme", std::string());
  proxy.host = blob.value("host", std::string());
  proxy.port = blob.value("port", 0);
  proxy.username = blob.value("username", std::string());
  proxy.password = blob.value("password", std::string());
  return proxy;
}

std::optional<NetworkProxyConfig> ReadNetworkProxy(
    const Environment& environment) {
  const std::optional<std::string> host =
      environment.Get("MELON_HTTP_PROXY_HOST");
  const std::optional<std::string> port =
      environment.Get("MELON_HTTP_PROXY_PORT");
  const std::string scheme =
      environment.GetOr("MELON_HTTP_PROXY_SCHEME", "http");
  if (!host.has_value() || host->empty() || !port.has_value()) {
    return std::nullopt;
  }
  return ParseNetworkProxyConfig(
      *host, *port, scheme,
      environment.GetOr("MELON_HTTP_PROXY_USERNAME", ""),
      environment.GetOr("MELON_HTTP_PROXY_PASSWORD", ""));
}

std::string BuildNetworkProxyUrl(const NetworkProxyConfig& proxy,
                                 bool include_credentials) {
  return TakeString(melon_rc_build_proxy_url(
      proxy.scheme.c_str(), proxy.host.c_str(), proxy.port,
      proxy.username.c_str(), proxy.password.c_str(),
      include_credentials ? 1 : 0));
}

RuntimeConfig RuntimeConfig::FromEnvironment(const Environment& environment) {
  const std::string contents = TakeString(melon_rc_from_env(
      AddressOf(false), AddressOf(true),
      const_cast<Environment*>(&environment), MELON_DISCORD_APPLICATION_ID));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  RuntimeConfig config;
  if (blob.is_discarded() || !blob.is_object()) {
    return config;
  }
  config.headless_ = blob.value("headless", false);
  config.vr_enabled_ = blob.value("vr_enabled", false);
  config.vr_mode_ = static_cast<VrMode>(blob.value("vr_mode", 0));
  config.vr_valid_ = blob.value("vr_valid", true);
  config.use_libsecret_ = blob.value("use_libsecret", false);
  config.open_game_directly_ = blob.value("open_game_directly", true);
  config.close_on_leave_ = blob.value("close_on_leave", false);
  config.roblox_library_path_ =
      blob.value("roblox_library_path", std::string("rbx_bin/libroblox.so"));
  config.graphics_backend_name_ =
      blob.value("graphics_backend_name", std::string("direct-vulkan"));
  config.graphics_backend_ = static_cast<GraphicsBackend>(
      blob.value("graphics_backend", 2));
  config.window_.width = blob.value("window_width", 1280);
  config.window_.height = blob.value("window_height", 720);
  config.window_.title = blob.value("window_title", std::string("Roblox"));
  config.window_.high_dpi = blob.value("window_high_dpi", false);
  config.window_.high_dpi_valid = blob.value("window_high_dpi_valid", true);
  config.theme_mode_ = blob.value("theme_mode", std::string("roblox"));
  config.server_history_ = blob.value("server_history", 20);

  if (blob.contains("device_profile") && blob["device_profile"].is_object()) {
    const auto& profile = blob["device_profile"];
    DeviceProfile parsed;
    parsed.name = profile.value("name", std::string());
    parsed.cache_key = profile.value("cache_key", std::string());
    parsed.device_class =
        static_cast<DeviceClass>(profile.value("device_class", 0));
    parsed.platform_name = profile.value("platform_name", std::string());
    parsed.display_name = profile.value("display_name", std::string());
    parsed.manufacturer = profile.value("manufacturer", std::string());
    parsed.model = profile.value("model", std::string());
    parsed.brand = profile.value("brand", std::string());
    parsed.device_code = profile.value("device_code", std::string());
    parsed.device_sku = profile.value("device_sku", std::string());
    parsed.soc_model = profile.value("soc_model", std::string());
    parsed.roblox_http_user_agent =
        profile.value("roblox_http_user_agent", std::string());
    parsed.touch_enabled = profile.value("touch_enabled", false);
    parsed.mouse_enabled = profile.value("mouse_enabled", true);
    parsed.keyboard_enabled = profile.value("keyboard_enabled", true);
    parsed.pc_hardware = profile.value("pc_hardware", true);
    config.device_profile_ = std::move(parsed);
  }
  config.device_profile_valid_ = blob.value("device_profile_valid", true);
  config.input_capabilities_.touch_enabled = blob.value("input_touch", false);
  config.input_capabilities_.mouse_enabled = blob.value("input_mouse", true);
  config.input_capabilities_.keyboard_enabled =
      blob.value("input_keyboard", true);
  config.input_capabilities_.raw_mouse = blob.value("input_raw_mouse", false);
  config.input_capabilities_.system_cursor =
      blob.value("input_system_cursor", false);
  config.input_capabilities_.hardware_cursor =
      blob.value("input_hardware_cursor", false);
  config.input_capabilities_.controller_deadzone =
      blob.value("input_deadzone", 5);
  if (blob.contains("roblox_http_user_agent") &&
      blob["roblox_http_user_agent"].is_string()) {
    config.roblox_http_user_agent_ =
        blob["roblox_http_user_agent"].get<std::string>();
  }
  config.frame_rate_ = FrameRateFromJson(blob.value("frame_rate", nlohmann::json::object()));
  config.vr_frame_rate_ =
      FrameRateFromJson(blob.value("vr_frame_rate", nlohmann::json::object()));
  config.vr_anti_aliasing_ =
      blob.value("vr_anti_aliasing", std::string("fxaa"));
  config.vr_spatial_toolbar_ = blob.value("vr_spatial_toolbar", true);
  if (blob.contains("vr_options") && blob["vr_options"].is_array()) {
    for (const auto& option : blob["vr_options"]) {
      if (option.is_array() && option.size() == 2 && option[0].is_string() &&
          option[1].is_string()) {
        config.vr_options_.emplace_back(option[0].get<std::string>(),
                                         option[1].get<std::string>());
      }
    }
  }
  config.vsync_mode_ = blob.value("vsync_mode", std::string("auto"));
  config.render_width_ = blob.value("render_width", 0);
  config.render_height_ = blob.value("render_height", 0);
  config.quality_level_ = blob.value("quality_level", 0);
  config.texture_compression_ = blob.value("texture_compression", true);
  config.smooth_texture_loading_ = blob.value("smooth_texture_loading", true);
  config.asset_overlay_ = blob.value("asset_overlay", true);
  config.texture_overrides_ = blob.value("texture_overrides", true);
  if (blob.contains("performance") && blob["performance"].is_object()) {
    const auto& performance = blob["performance"];
    config.performance_.multithreaded_rendering =
        performance.value("multithreaded_rendering", false);
    config.performance_.physical_core_count =
        performance.value("physical_core_count", 0);
    config.performance_.memory_limit_mb =
        performance.value("memory_limit_mb", std::uint64_t{0});
    config.performance_.memory_limit_valid =
        performance.value("memory_limit_valid", true);
    config.performance_.game_mode = static_cast<GameModePolicy>(
        performance.value("game_mode", 0));
    config.performance_.game_mode_valid =
        performance.value("game_mode_valid", true);
    config.performance_.physics_worker_mode =
        static_cast<PhysicsWorkerMode>(performance.value("physics_worker_mode", 0));
    config.performance_.physics_worker_mode_valid =
        performance.value("physics_worker_mode_valid", true);
  }
  config.audio_output_device_ =
      blob.value("audio_output_device", std::string("default"));
  config.audio_output_device_valid_ =
      blob.value("audio_output_device_valid", true);
  config.audio_input_device_ =
      blob.value("audio_input_device", std::string("default"));
  config.audio_input_device_valid_ =
      blob.value("audio_input_device_valid", true);
  config.use_system_proxy_ = blob.value("use_system_proxy", false);
  if (blob.contains("network_proxy") && blob["network_proxy"].is_object() &&
      blob["network_proxy"].value("present", false)) {
    const auto& proxy = blob["network_proxy"];
    NetworkProxyConfig parsed;
    parsed.scheme = proxy.value("scheme", std::string("http"));
    parsed.host = proxy.value("host", std::string());
    parsed.port = proxy.value("port", 0);
    parsed.username = proxy.value("username", std::string());
    parsed.password = proxy.value("password", std::string());
    config.network_proxy_ = std::move(parsed);
  }
  if (blob.contains("ca_bundle") && blob["ca_bundle"].is_object()) {
    const auto& ca = blob["ca_bundle"];
    if (ca.value("present", false)) {
      config.ca_bundle_ = ca.value("path", std::string());
    }
    config.ca_bundle_valid_ = ca.value("valid", true);
  }
  if (blob.contains("discord_rpc") && blob["discord_rpc"].is_object()) {
    const auto& discord = blob["discord_rpc"];
    config.discord_rpc_.enabled = discord.value("enabled", true);
    config.discord_rpc_.show_place_name =
        discord.value("show_place_name", true);
    config.discord_rpc_.show_elapsed_time =
        discord.value("show_elapsed_time", true);
    config.discord_rpc_.join_enabled = discord.value("join_enabled", true);
    config.discord_rpc_.public_servers_only =
        discord.value("public_servers_only", true);
    config.discord_rpc_.join_button_label =
        discord.value("join_button_label", std::string("Join Server"));
    config.discord_rpc_.application_id =
        discord.value("application_id", std::string());
    if (discord.contains("text") && discord["text"].is_object()) {
      const auto& text = discord["text"];
      config.discord_rpc_.text.title = text.value("title", std::string("Roblox"));
      config.discord_rpc_.text.browsing =
          text.value("browsing", std::string("Browsing experiences"));
      config.discord_rpc_.text.joining =
          text.value("joining", std::string("Joining an experience"));
      config.discord_rpc_.text.playing =
          text.value("playing", std::string("Playing {place_name}"));
      config.discord_rpc_.text.state =
          text.value("state", std::string("by {creator_name}"));
      config.discord_rpc_.text.unknown_place =
          text.value("unknown_place", std::string("Unknown experience"));
    }
    if (discord.contains("images") && discord["images"].is_object()) {
      const auto& images = discord["images"];
      config.discord_rpc_.images.large =
          images.value("large", std::string("{place_icon}"));
      config.discord_rpc_.images.large_text =
          images.value("large_text", std::string("{place_name}"));
      config.discord_rpc_.images.small =
          images.value("small", std::string("roblox_small"));
      config.discord_rpc_.images.small_text =
          images.value("small_text", std::string("Roblox"));
    }
  }
  config.discord_rpc_valid_ = blob.value("discord_rpc_valid", true);
  if (blob.contains("unsafe_overrides") &&
      blob["unsafe_overrides"].is_array()) {
    for (const auto& name : blob["unsafe_overrides"]) {
      if (name.is_string()) {
        config.unsafe_detached_thread_overrides_.push_back(
            name.get<std::string>());
      }
    }
  }
  return config;
}

GraphicsBackend RuntimeConfig::ParseGraphicsBackend(std::string_view name) {
  const std::string text(name);
  return static_cast<GraphicsBackend>(melon_rc_graphics_backend(text.c_str()));
}

}  // namespace runtime
}  // namespace melon
