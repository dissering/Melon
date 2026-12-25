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
char* melon_rc_validity(const char* config_json);
char* melon_rc_export_plan(const char* config_json);
char* melon_rc_proxy_plan(const char* config_json);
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

// Serializes the resolved config into the JSON shape the Rust
// runtime-config crate's validity/export planners consume (the same
// shape its from_environment produces).
nlohmann::json ConfigToJson(const RuntimeConfig& config) {
  const DeviceProfile& device = config.device_profile();
  const DiscordRpcConfig& discord = config.discord_rpc();
  nlohmann::json vr_options = nlohmann::json::array();
  for (const auto& [name, value] : config.vr_options()) {
    vr_options.push_back({name, value});
  }
  nlohmann::json unsafe_overrides = nlohmann::json::array();
  for (const auto& name : config.unsafe_detached_thread_overrides()) {
    unsafe_overrides.push_back(name);
  }
  nlohmann::json json;
  json["headless"] = config.headless();
  json["vr_enabled"] = config.vr_enabled();
  json["vr_mode"] = static_cast<int>(config.vr_mode());
  json["vr_valid"] = config.vr_valid();
  json["use_libsecret"] = config.use_libsecret();
  json["open_game_directly"] = config.open_game_directly();
  json["close_on_leave"] = config.close_on_leave();
  json["roblox_library_path"] = config.roblox_library_path().string();
  json["graphics_backend_name"] = config.graphics_backend_name();
  json["graphics_backend"] = static_cast<int>(config.graphics_backend());
  json["window_width"] = config.window().width;
  json["window_height"] = config.window().height;
  json["window_title"] = config.window().title;
  json["window_high_dpi"] = config.window().high_dpi;
  json["window_high_dpi_valid"] = config.window().high_dpi_valid;
  json["theme_mode"] = config.theme_mode();
  json["server_history"] = config.server_history();
  json["device_profile"] = {
      {"name", device.name},
      {"cache_key", device.cache_key},
      {"device_class", static_cast<int>(device.device_class)},
      {"platform_name", device.platform_name},
      {"display_name", device.display_name},
      {"manufacturer", device.manufacturer},
      {"model", device.model},
      {"brand", device.brand},
      {"device_code", device.device_code},
      {"device_sku", device.device_sku},
      {"soc_model", device.soc_model},
      {"roblox_http_user_agent", device.roblox_http_user_agent},
      {"touch_enabled", device.touch_enabled},
      {"mouse_enabled", device.mouse_enabled},
      {"keyboard_enabled", device.keyboard_enabled},
      {"pc_hardware", device.pc_hardware},
  };
  json["device_profile_valid"] = config.device_profile_valid();
  json["input_touch"] = config.input_capabilities().touch_enabled;
  json["input_mouse"] = config.input_capabilities().mouse_enabled;
  json["input_keyboard"] = config.input_capabilities().keyboard_enabled;
  json["input_raw_mouse"] = config.input_capabilities().raw_mouse;
  json["input_system_cursor"] = config.input_capabilities().system_cursor;
  json["input_hardware_cursor"] = config.input_capabilities().hardware_cursor;
  json["input_deadzone"] = config.input_capabilities().controller_deadzone;
  json["roblox_http_user_agent"] =
      config.roblox_http_user_agent().has_value()
          ? nlohmann::json(*config.roblox_http_user_agent())
          : nullptr;
  json["frame_rate"] = {{"mode", static_cast<int>(config.frame_rate().mode)},
                        {"fixed_fps", config.frame_rate().fixed_fps}};
  json["vr_frame_rate"] = {
      {"mode", static_cast<int>(config.vr_frame_rate().mode)},
      {"fixed_fps", config.vr_frame_rate().fixed_fps}};
  json["vr_anti_aliasing"] = config.vr_anti_aliasing();
  json["vr_spatial_toolbar"] = config.vr_spatial_toolbar();
  json["vr_options"] = std::move(vr_options);
  json["vsync_mode"] = config.vsync_mode();
  json["render_width"] = config.render_width();
  json["render_height"] = config.render_height();
  json["quality_level"] = config.quality_level();
  json["texture_compression"] = config.texture_compression();
  json["smooth_texture_loading"] = config.smooth_texture_loading();
  json["asset_overlay"] = config.asset_overlay();
  json["texture_overrides"] = config.texture_overrides();
  json["performance"] = {
      {"multithreaded_rendering", config.performance().multithreaded_rendering},
      {"physical_core_count", config.performance().physical_core_count},
      {"memory_limit_mb", config.performance().memory_limit_mb},
      {"memory_limit_valid", config.performance().memory_limit_valid},
      {"game_mode", static_cast<int>(config.performance().game_mode)},
      {"game_mode_valid", config.performance().game_mode_valid},
      {"physics_worker_mode",
       static_cast<int>(config.performance().physics_worker_mode)},
      {"physics_worker_mode_valid",
       config.performance().physics_worker_mode_valid},
  };
  json["audio_output_device"] = config.audio_output_device();
  json["audio_output_device_valid"] = config.audio_output_device_valid();
  json["audio_input_device"] = config.audio_input_device();
  json["audio_input_device_valid"] = config.audio_input_device_valid();
  json["use_system_proxy"] = config.use_system_proxy();
  if (config.network_proxy().has_value()) {
    const NetworkProxyConfig& proxy = *config.network_proxy();
    json["network_proxy"] = {{"present", true},
                             {"scheme", proxy.scheme},
                             {"host", proxy.host},
                             {"port", proxy.port},
                             {"username", proxy.username},
                             {"password", proxy.password}};
  } else {
    json["network_proxy"] = {{"present", false}};
  }
  json["ca_bundle"] = {
      {"present", config.ca_bundle().has_value()},
      {"path", config.ca_bundle().has_value() ? config.ca_bundle()->string()
                                               : std::string()},
      {"valid", config.ca_bundle_valid()},
  };
  json["discord_rpc"] = {
      {"enabled", discord.enabled},
      {"show_place_name", discord.show_place_name},
      {"show_elapsed_time", discord.show_elapsed_time},
      {"join_enabled", discord.join_enabled},
      {"public_servers_only", discord.public_servers_only},
      {"join_button_label", discord.join_button_label},
      {"application_id", discord.application_id},
      {"text",
       {{"title", discord.text.title},
        {"browsing", discord.text.browsing},
        {"joining", discord.text.joining},
        {"playing", discord.text.playing},
        {"state", discord.text.state},
        {"unknown_place", discord.text.unknown_place}}},
      {"images",
       {{"large", discord.images.large},
        {"large_text", discord.images.large_text},
        {"small", discord.images.small},
        {"small_text", discord.images.small_text}}},
  };
  json["discord_rpc_valid"] = config.discord_rpc_valid();
  json["unsafe_overrides"] = std::move(unsafe_overrides);
  return json;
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
  {
    const std::string text = ConfigToJson(result.config).dump();
    result.error = TakeRcfString(melon_rc_validity(text.c_str()));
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

namespace {

bool ApplyAssignments(const nlohmann::json& assignments, std::string* error) {
  if (!assignments.is_array()) return true;
  for (const auto& item : assignments) {
    if (item.is_array() && item.size() == 2 && item[0].is_string() &&
        item[1].is_string()) {
      if (!SetEnvironmentValue(item[0].get<std::string>().c_str(),
                               item[1].get<std::string>(), error)) {
        return false;
      }
    }
  }
  return true;
}

}  // namespace

bool ExportRuntimeConfigEnvironment(const RuntimeConfig& config,
                                    std::string* error) {
  const std::string text = ConfigToJson(config).dump();
  const auto blob = nlohmann::json::parse(
      TakeRcfString(melon_rc_export_plan(text.c_str())), nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    if (error != nullptr) *error = "cannot export an invalid VR configuration";
    return false;
  }
  const std::string plan_error = blob.value("error", std::string());
  if (!plan_error.empty()) {
    if (error != nullptr) *error = plan_error;
    return false;
  }
  if (blob.contains("assignments") &&
      !ApplyAssignments(blob["assignments"], error)) {
    return false;
  }
  if (blob.contains("unsets") && blob["unsets"].is_array()) {
    for (const auto& name : blob["unsets"]) {
      if (name.is_string() &&
          !UnsetEnvironmentValue(name.get<std::string>().c_str(), error)) {
        return false;
      }
    }
  }
  return ExportNetworkProxyEnvironment(config, error);
}

bool ExportNetworkProxyEnvironment(const RuntimeConfig& config,
                                   std::string* error) {
  if (!config.network_proxy().has_value()) return true;
  const std::string text = ConfigToJson(config).dump();
  const auto blob = nlohmann::json::parse(
      TakeRcfString(melon_rc_proxy_plan(text.c_str())), nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return false;
  if (blob.contains("assignments")) {
    return ApplyAssignments(blob["assignments"], error);
  }
  return true;
}

}  // namespace runtime
}  // namespace melon
