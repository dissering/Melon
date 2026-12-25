#include "runtime/runtime_config_file.h"

#include <nlohmann/json.hpp>

#include <algorithm>
#include <array>
#include <cerrno>
#include <charconv>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace melon {
namespace runtime {
namespace {

using ValueMap = std::unordered_map<std::string, std::string>;

class LayeredEnvironment final : public Environment {
 public:
  LayeredEnvironment(const Environment& primary, ValueMap fallback)
      : primary_(primary), fallback_(std::move(fallback)) {}

  std::optional<std::string> Get(std::string_view name) const override {
    const std::optional<std::string> primary = primary_.Get(name);
    if (primary.has_value()) {
      return primary;
    }
    const auto found = fallback_.find(std::string(name));
    return found == fallback_.end() ? std::nullopt
                                    : std::optional<std::string>(found->second);
  }

 private:
  const Environment& primary_;
  ValueMap fallback_;
};

extern "C" {
char* melon_rcf_load_file(const char* path);
char* melon_rcf_parse_text(const char* text, const char* source);
char* melon_rcf_validate(const char* yaml_json);
char* melon_rcf_resolve(const char* yaml_json, int file_loaded,
                                int eye_offset_present,
                                int world_scale_present);
void melon_rcf_free_string(char* text);
}

std::string TakeRcfString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_rcf_free_string(text);
  return result;
}

// Shared tail of LoadYaml/ParseYaml below: decode the Rust outcome JSON
// into the caller's map/error. Returns false exactly when Rust reported
// an error (a missing file is loaded=false with no error and succeeds).
bool ApplyRcfOutcome(const std::string& contents, ValueMap* values,
                     bool* loaded, std::string* error) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "invalid YAML in runtime configuration";
    *loaded = false;
    return false;
  }
  *loaded = blob.value("loaded", false);
  *error = blob.value("error", std::string());
  if (blob.contains("values") && blob["values"].is_object()) {
    for (const auto& [key, value] : blob["values"].items()) {
      if (value.is_string()) {
        (*values)[key] = value.get<std::string>();
      }
    }
  }
  return error->empty();
}

bool ValidateAndMap(const ValueMap& yaml, ValueMap* environment,
                    std::string* error) {
  nlohmann::json input = nlohmann::json::object();
  for (const auto& [key, value] : yaml) {
    input[key] = value;
  }
  const std::string text = input.dump();
  const std::string contents =
      TakeRcfString(melon_rcf_validate(text.c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "unknown runtime configuration key";
    return false;
  }
  *error = blob.value("error", std::string());
  if (blob.contains("environment") && blob["environment"].is_object()) {
    for (const auto& [key, value] : blob["environment"].items()) {
      if (value.is_string()) {
        (*environment)[key] = value.get<std::string>();
      }
    }
  }
  return error->empty();
}

bool ParseYaml(std::string_view contents, const std::string& source,
               ValueMap* values, bool* loaded, std::string* error);

bool LoadYaml(const std::filesystem::path& path, ValueMap* values, bool* loaded,
              std::string* error) {
  const std::string contents =
      TakeRcfString(melon_rcf_load_file(path.c_str()));
  return ApplyRcfOutcome(contents, values, loaded, error);
}

bool ParseYaml(std::string_view contents, const std::string& source,
               ValueMap* values, bool* loaded, std::string* error) {
  const std::string text(contents);
  const std::string outcome =
      TakeRcfString(melon_rcf_parse_text(text.c_str(), source.c_str()));
  return ApplyRcfOutcome(outcome, values, loaded, error);
}

std::string FrameRateValue(const FrameRatePolicy& policy) {
  if (policy.mode == FrameRateLimitMode::kUnmanaged) {
    return "-1";
  }
  if (policy.mode == FrameRateLimitMode::kUnlimited) {
    return "unlimited";
  }
  if (policy.mode == FrameRateLimitMode::kFixed) {
    return std::to_string(policy.fixed_fps);
  }
  return "display";
}

bool SetEnvironmentValue(const char* name, const std::string& value,
                         std::string* error) {
  if (setenv(name, value.c_str(), 1) == 0) {
    return true;
  }
  if (error != nullptr) {
    *error = std::string("cannot export resolved runtime setting: ") + name;
  }
  return false;
}

bool UnsetEnvironmentValue(const char* name, std::string* error) {
  if (unsetenv(name) == 0) {
    return true;
  }
  if (error != nullptr) {
    *error = std::string("cannot clear resolved runtime setting: ") + name;
  }
  return false;
}

RuntimeConfigLoadResult Resolve(const Environment& environment, ValueMap yaml,
                                RuntimeConfigLoadResult result) {
  // The culprit-drop validation loop lives in the Rust
  // runtime-config-file crate; building the RuntimeConfig from the
  // layered environment and its validity checks stay here.
  nlohmann::json input = nlohmann::json::object();
  for (const auto& [key, value] : yaml) {
    input[key] = value;
  }
  const bool eye_offset =
      environment.Get("MELON_VR_EYE_OFFSET_SCALE").has_value();
  const bool world_scale =
      environment.Get("MELON_VR_WORLD_SCALE").has_value();
  const std::string contents = TakeRcfString(melon_rcf_resolve(
      input.dump().c_str(), result.file_loaded ? 1 : 0, eye_offset ? 1 : 0,
      world_scale ? 1 : 0));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  ValueMap fallback;
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "unknown runtime configuration key";
    return result;
  }
  if (blob.contains("fallback") && blob["fallback"].is_object()) {
    for (const auto& [key, value] : blob["fallback"].items()) {
      if (value.is_string()) {
        fallback[key] = value.get<std::string>();
      }
    }
  }
  if (blob.contains("ignored") && blob["ignored"].is_array()) {
    for (const auto& item : blob["ignored"]) {
      IgnoredConfigKey ignored;
      ignored.key = item.value("key", std::string());
      ignored.reason = item.value("reason", std::string());
      ignored.unknown_key = item.value("unknown_key", false);
      ignored.value = item.value("value", std::string());
      result.ignored.push_back(std::move(ignored));
    }
  }
  const std::string error = blob.value("error", std::string());
  if (!error.empty()) {
    result.error = error;
    return result;
  }
  const LayeredEnvironment layered(environment, std::move(fallback));
  result.config = RuntimeConfig::FromEnvironment(layered);
  if (!result.config.frame_rate().valid()) {
    result.error = "frame-rate policy is invalid";
  } else if (!result.config.vr_frame_rate().valid()) {
    result.error = "VR frame-rate policy is invalid";
  } else if (!result.config.vr_valid()) {
    result.error = "VR configuration is invalid: MELON_VR_ENABLED must be "
                   "1/0, true/false, or on/off, and MELON_VR_MODE on, off, "
                   "or auto";
  } else if (!result.config.device_profile_valid()) {
    result.error = "device profile is invalid";
  } else if (!result.config.input_capabilities().touch_enabled &&
             !result.config.input_capabilities().mouse_enabled &&
             !result.config.input_capabilities().keyboard_enabled) {
    result.error = "device must expose at least one usable input capability";
  } else if (result.config.graphics_backend() == GraphicsBackend::kUnknown) {
    result.error = "graphics backend is invalid";
  } else if (!result.config.theme_mode_valid()) {
    result.error = "theme mode is invalid";
  } else if (!result.config.window().high_dpi_valid) {
    result.error = "window high-DPI policy is invalid";
  } else if (result.config.vsync_mode() != "auto" &&
             result.config.vsync_mode() != "on" &&
             result.config.vsync_mode() != "off") {
    result.error = "VSync policy is invalid";
  } else if (result.config.render_width() < 0 ||
             result.config.render_width() > 7680 ||
             result.config.render_height() < 0 ||
             result.config.render_height() > 7680) {
    result.error = "graphics.render_width/render_height must be from 0 to 7680";
  } else if (result.config.quality_level() < 0 ||
             result.config.quality_level() > 21) {
    result.error = "graphics.quality_level must be from 0 to 21";
  } else if (!result.config.audio_output_device_valid()) {
    result.error = "audio output device is invalid";
  } else if (!result.config.audio_input_device_valid()) {
    result.error = "audio input device is invalid";
  } else if (!result.config.performance().memory_limit_valid) {
    result.error = "memory-limit policy is invalid";
  } else if (!result.config.performance().game_mode_valid) {
    result.error = "GameMode policy is invalid";
  } else if (!result.config.performance().physics_worker_mode_valid) {
    result.error = "physics worker policy is invalid";
  } else if (!result.config.ca_bundle_valid()) {
    result.error = "CA bundle path is invalid";
  } else if (!result.config.discord_rpc_valid()) {
    result.error = "Discord Rich Presence configuration is invalid";
  }
  return result;
}

}  // namespace

RuntimeConfigLoadResult LoadRuntimeConfig(
    const Environment& environment, const std::filesystem::path& config_file) {
  RuntimeConfigLoadResult result;
  ValueMap yaml;
  if (!LoadYaml(config_file, &yaml, &result.file_loaded, &result.error)) {
    return result;
  }
  return Resolve(environment, std::move(yaml), std::move(result));
}

RuntimeConfigLoadResult LoadRuntimeConfigText(const Environment& environment,
                                              std::string_view text) {
  RuntimeConfigLoadResult result;
  ValueMap yaml;
  if (!ParseYaml(text, "runtime configuration text", &yaml,
                 &result.file_loaded, &result.error)) {
    return result;
  }
  return Resolve(environment, std::move(yaml), std::move(result));
}

bool ExportRuntimeConfigEnvironment(const RuntimeConfig& config,
                                    std::string* error) {
  if (!config.vr_valid()) {
    if (error != nullptr) *error = "cannot export an invalid VR configuration";
    return false;
  }
  if (config.render_width() < 0 || config.render_width() > 7680 ||
      config.render_height() < 0 || config.render_height() > 7680) {
    if (error != nullptr) *error = "cannot export an invalid render resolution";
    return false;
  }
  if (!config.device_profile_valid()) {
    if (error != nullptr) {
      *error = "cannot export an invalid device profile";
    }
    return false;
  }
  if (!config.audio_output_device_valid()) {
    if (error != nullptr) {
      *error = "cannot export an invalid audio output device";
    }
    return false;
  }
  if (!config.audio_input_device_valid()) {
    if (error != nullptr) {
      *error = "cannot export an invalid audio input device";
    }
    return false;
  }
  if (!config.performance().memory_limit_valid) {
    if (error != nullptr) {
      *error = "cannot export an invalid memory-limit policy";
    }
    return false;
  }
  if (!config.performance().game_mode_valid) {
    if (error != nullptr) {
      *error = "cannot export an invalid GameMode policy";
    }
    return false;
  }
  if (!config.performance().physics_worker_mode_valid) {
    if (error != nullptr) {
      *error = "cannot export an invalid physics worker policy";
    }
    return false;
  }
  if (!config.ca_bundle_valid()) {
    if (error != nullptr) {
      *error = "cannot export an invalid CA bundle path";
    }
    return false;
  }
  if (!config.discord_rpc_valid()) {
    if (error != nullptr) {
      *error = "cannot export an invalid Discord Rich Presence policy";
    }
    return false;
  }
  const DeviceProfile& device = config.device_profile();
  const bool base_exported =
      SetEnvironmentValue("MELON_HEADLESS", config.headless() ? "1" : "0",
                          error) &&
      SetEnvironmentValue("MELON_VR_ENABLED", config.vr_enabled() ? "1" : "0",
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_PROFILE", std::string(device.name),
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_CLASS",
                          std::string(DeviceClassName(device.device_class)),
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_PLATFORM_NAME",
                          std::string(device.platform_name), error) &&
      SetEnvironmentValue("MELON_DEVICE_NAME",
                          std::string(device.display_name), error) &&
      SetEnvironmentValue("MELON_DEVICE_MANUFACTURER",
                          std::string(device.manufacturer), error) &&
      SetEnvironmentValue("MELON_DEVICE_MODEL", std::string(device.model),
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_BRAND", std::string(device.brand),
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_CODE",
                          std::string(device.device_code), error) &&
      SetEnvironmentValue("MELON_DEVICE_SKU", std::string(device.device_sku),
                          error) &&
      SetEnvironmentValue("MELON_DEVICE_SOC_MODEL",
                          std::string(device.soc_model), error) &&
      SetEnvironmentValue("ROBLOX_LIB_PATH",
                          config.roblox_library_path().string(), error) &&
      SetEnvironmentValue("MELON_GRAPHICS_BACKEND",
                          config.graphics_backend_name(), error) &&
      SetEnvironmentValue("MELON_THEME", config.theme_mode(), error) &&
      SetEnvironmentValue("MELON_WIN_WIDTH",
                          std::to_string(config.window().width), error) &&
      SetEnvironmentValue("MELON_WIN_HEIGHT",
                          std::to_string(config.window().height), error) &&
      SetEnvironmentValue("MELON_WIN_TITLE", config.window().title, error) &&
      SetEnvironmentValue("MELON_WIN_HIGH_DPI",
                          config.window().high_dpi ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_CLOSE_ON_LEAVE",
                          config.close_on_leave() ? "1" : "0", error) &&
      SetEnvironmentValue(
          "MELON_TOUCH_MODE",
          config.input_capabilities().touch_enabled ? "on" : "off", error) &&
      SetEnvironmentValue(
          "MELON_MOUSE_MODE",
          config.input_capabilities().mouse_enabled ? "on" : "off", error) &&
      SetEnvironmentValue(
          "MELON_KEYBOARD_MODE",
          config.input_capabilities().keyboard_enabled ? "on" : "off", error) &&
      SetEnvironmentValue("MELON_RAW_MOUSE",
                          config.input_capabilities().raw_mouse ? "on" : "off",
                          error) &&
      SetEnvironmentValue(
          "MELON_SYSTEM_CURSOR",
          config.input_capabilities().system_cursor ? "on" : "off", error) &&
      SetEnvironmentValue(
          "MELON_HARDWARE_CURSOR",
          config.input_capabilities().hardware_cursor ? "on" : "off", error) &&
      SetEnvironmentValue(
          "MELON_CONTROLLER_DEADZONE",
          std::to_string(config.input_capabilities().controller_deadzone),
          error) &&
      SetEnvironmentValue("MELON_SERVER_HISTORY",
                          std::to_string(config.server_history()), error) &&
      SetEnvironmentValue("MELON_OPEN_GAME_DIRECTLY",
                          config.open_game_directly() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_DESKTOP_PLAYABILITY",
                          config.desktop_playability() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_FRAME_RATE_LIMIT",
                          FrameRateValue(config.frame_rate()), error) &&
      SetEnvironmentValue("MELON_VR_FRAME_RATE_LIMIT",
                          FrameRateValue(config.vr_frame_rate()), error) &&
      SetEnvironmentValue("MELON_VR_ANTI_ALIASING",
                          config.vr_anti_aliasing(), error) &&
      SetEnvironmentValue("MELON_VR_SPATIAL_TOOLBAR",
                          config.vr_spatial_toolbar() ? "on" : "off", error) &&
      SetEnvironmentValue("MELON_VSYNC", config.vsync_mode(), error) &&
      SetEnvironmentValue("MELON_ETC2_BC_TRANSCODE",
                          config.texture_compression() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_ETC2_ENCODE_BUDGET",
                          config.smooth_texture_loading() ? "1" : "0",
                          error) &&
      SetEnvironmentValue("MELON_ASSET_OVERLAY",
                          config.asset_overlay() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_TEXTURE_OVERRIDES",
                          config.texture_overrides() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_RENDER_WIDTH",
                          std::to_string(config.render_width()), error) &&
      SetEnvironmentValue("MELON_RENDER_HEIGHT",
                          std::to_string(config.render_height()), error) &&
      SetEnvironmentValue("MELON_QUALITY_LEVEL",
                          std::to_string(config.quality_level()), error) &&
      SetEnvironmentValue(
          "MELON_MULTITHREADED_RENDERING",
          config.performance().multithreaded_rendering ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_PHYSICS_WORKER_MODE",
                          std::string(PhysicsWorkerModeName(
                              config.performance().physics_worker_mode)),
                          error) &&
      SetEnvironmentValue("MELON_MEMORY_LIMIT_MB",
                          std::to_string(config.performance().memory_limit_mb),
                          error) &&
      SetEnvironmentValue("MELON_GAMEMODE",
                          GameModePolicyName(config.performance().game_mode),
                          error) &&
      SetEnvironmentValue("MELON_AUDIO_OUTPUT_DEVICE",
                          config.audio_output_device(), error) &&
      SetEnvironmentValue("MELON_AUDIO_INPUT_DEVICE",
                          config.audio_input_device(), error) &&
      SetEnvironmentValue("MELON_USE_SYSTEM_PROXY",
                          config.use_system_proxy() ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_ENABLED",
                          config.discord_rpc().enabled ? "1" : "0", error) &&
      SetEnvironmentValue(
          "MELON_DISCORD_RPC_SHOW_PLACE_NAME",
          config.discord_rpc().show_place_name ? "1" : "0", error) &&
      SetEnvironmentValue(
          "MELON_DISCORD_RPC_SHOW_ELAPSED_TIME",
          config.discord_rpc().show_elapsed_time ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_JOIN_ENABLED",
                          config.discord_rpc().join_enabled ? "1" : "0",
                          error) &&
      SetEnvironmentValue(
          "MELON_DISCORD_RPC_PUBLIC_SERVERS_ONLY",
          config.discord_rpc().public_servers_only ? "1" : "0", error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_JOIN_BUTTON_LABEL",
                          config.discord_rpc().join_button_label, error) &&
      SetEnvironmentValue("MELON_DISCORD_APPLICATION_ID",
                          config.discord_rpc().application_id, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_BROWSING",
                          config.discord_rpc().text.browsing, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_JOINING",
                          config.discord_rpc().text.joining, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_PLAYING",
                          config.discord_rpc().text.playing, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_STATE",
                          config.discord_rpc().text.state, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_UNKNOWN_PLACE",
                          config.discord_rpc().text.unknown_place, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_TEXT_TITLE",
                          config.discord_rpc().text.title, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_IMAGE_LARGE",
                          config.discord_rpc().images.large, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_IMAGE_LARGE_TEXT",
                          config.discord_rpc().images.large_text, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_IMAGE_SMALL",
                          config.discord_rpc().images.small, error) &&
      SetEnvironmentValue("MELON_DISCORD_RPC_IMAGE_SMALL_TEXT",
                          config.discord_rpc().images.small_text, error);
  if (!base_exported) {
    return false;
  }
  for (const auto& [name, value] : config.vr_options()) {
    if (!SetEnvironmentValue(name.c_str(), value, error)) {
      return false;
    }
  }
  if (config.ca_bundle().has_value()) {
    if (!SetEnvironmentValue("MELON_CA_BUNDLE",
                             config.ca_bundle()->string(), error)) {
      return false;
    }
  } else if (!UnsetEnvironmentValue("MELON_CA_BUNDLE", error)) {
    return false;
  }
  if (config.roblox_http_user_agent().has_value() &&
      !SetEnvironmentValue("MELON_USER_AGENT",
                           *config.roblox_http_user_agent(), error)) {
    return false;
  }
  if (!config.roblox_http_user_agent().has_value() &&
      !UnsetEnvironmentValue("MELON_USER_AGENT", error)) {
    return false;
  }
  return base_exported && ExportNetworkProxyEnvironment(config, error);
}

bool ExportNetworkProxyEnvironment(const RuntimeConfig& config,
                                   std::string* error) {
  if (!config.network_proxy().has_value()) return true;
  const std::string proxy_url =
      BuildNetworkProxyUrl(*config.network_proxy(), true);
  const bool native_proxy = config.network_proxy()->scheme == "http" &&
                            config.network_proxy()->username.empty();
  return SetEnvironmentValue("MELON_HTTP_PROXY_HOST",
                             config.network_proxy()->host, error) &&
         SetEnvironmentValue("MELON_HTTP_PROXY_PORT",
                             std::to_string(config.network_proxy()->port),
                             error) &&
         SetEnvironmentValue("MELON_HTTP_PROXY_SCHEME",
                             config.network_proxy()->scheme, error) &&
         SetEnvironmentValue("MELON_HTTP_PROXY_USERNAME",
                             config.network_proxy()->username, error) &&
         SetEnvironmentValue("MELON_HTTP_PROXY_PASSWORD",
                             config.network_proxy()->password, error) &&
         SetEnvironmentValue("http_proxy", proxy_url, error) &&
         SetEnvironmentValue("https_proxy", proxy_url, error) &&
         SetEnvironmentValue("all_proxy", proxy_url, error) &&
         SetEnvironmentValue("no_proxy", "", error) &&
         SetEnvironmentValue("NO_PROXY", "", error) &&
         SetEnvironmentValue("MELON_NATIVE_SET_HTTP_CLIENT_PROXY",
                             native_proxy ? "1" : "0", error);
}

}  // namespace runtime
}  // namespace melon
