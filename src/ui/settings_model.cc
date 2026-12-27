#include "ui/settings_model.h"

#define JSON_NOEXCEPTION 1
#include <algorithm>
#include <charconv>
#include <cmath>
#include <iostream>
#include <nlohmann/json.hpp>
#include <optional>
#include <set>
#include <system_error>
#include <vector>

#include "runtime/device_profile.h"
#include "runtime/frame_rate_policy.h"
#include "runtime/roblox_global_settings.h"
#include "runtime/runtime_config.h"
#include "runtime/runtime_config_bootstrap.h"
#include "runtime/runtime_config_editor.h"
#include "runtime/runtime_config_store.h"
#include "services/client_settings_service.h"

namespace melon {
namespace ui {

namespace {

constexpr std::string_view kRobloxKeyPrefix = "roblox.";

Setting RobloxToggle(std::string_view key, std::string_view title,
                       std::string_view subtitle, std::string_view fallback) {
  Setting setting;
  setting.key = key;
  setting.title = title;
  setting.subtitle = subtitle;
  setting.kind = SettingKind::kToggle;
  setting.default_value = fallback;
  setting.roblox_type = "bool";
  return setting;
}

Setting RobloxText(std::string_view key, std::string_view title,
                     std::string_view subtitle, std::string_view fallback,
                     std::string_view roblox_type) {
  Setting setting;
  setting.key = key;
  setting.title = title;
  setting.subtitle = subtitle;
  setting.kind = SettingKind::kText;
  setting.default_value = fallback;
  setting.roblox_type = roblox_type;
  return setting;
}

Setting RobloxChoice(std::string_view key, std::string_view title,
                       std::string_view subtitle,
                       std::vector<SettingChoice> choices,
                       std::string_view fallback) {
  Setting setting;
  setting.key = key;
  setting.title = title;
  setting.subtitle = subtitle;
  setting.kind = SettingKind::kChoice;
  setting.choices = std::move(choices);
  setting.default_value = fallback;
  setting.roblox_type = "token";
  return setting;
}

Setting Live(Setting setting) {
  setting.live = true;
  return setting;
}

std::vector<SettingsPage> MarkLive(std::vector<SettingsPage> pages) {
  constexpr std::string_view kDiscord = "integrations.discord_rpc.";
  for (SettingsPage& page : pages) {
    for (SettingsGroup& group : page.groups) {
      for (Setting& setting : group.settings) {
        const std::string_view key = setting.key;
        const bool presence = key.substr(0, kDiscord.size()) == kDiscord &&
                              key != "integrations.discord_rpc.enabled";
        if (presence || key == "window.title" || key == "input.raw_mouse" ||
            key == "input.controller_deadzone" ||
            key == "performance.memory_limit_mb" ||
            key == "audio.output_device") {
          setting.live = true;
        }
        setting.applies_here = key == "launcher.window_opacity" ||
                               key == "launcher.after_play" ||
                               key == "launcher.reopen_after_game";
      }
    }
  }
  return pages;
}

Setting ConfirmOff(Setting setting, std::string_view title,
                   std::string_view body) {
  setting.confirm_off_title = title;
  setting.confirm_off_body = body;
  return setting;
}

constexpr std::string_view kTouchKey = "device.touch";
constexpr std::string_view kTouchKeyWithoutDevice = "input.touch_enabled";
constexpr std::string_view kMouseKey = "device.mouse";
constexpr std::string_view kKeyboardKey = "device.keyboard";
constexpr std::string_view kDeviceKey = "device";
constexpr std::string_view kDeviceTypeKey = "device.type";
constexpr std::string_view kPlayabilityKey =
    "compatibility.desktop_playability";
constexpr std::string_view kVrModeKey = "vr.mode";
constexpr std::string_view kVrEnabledKey = "vr.enabled";
constexpr std::string_view kProxyKey = "network.proxy";
constexpr std::string_view kProxyHostKey = "network.proxy_host";
constexpr std::string_view kProxyPortKey = "network.proxy_port";
constexpr std::string_view kProxySchemeKey = "network.proxy_scheme";
constexpr std::string_view kProxyUsernameKey = "network.proxy_username";
constexpr std::string_view kProxyPasswordKey = "network.proxy_password";

runtime::RuntimeConfigValue Get(std::string_view text, std::string_view key) {
  return runtime::GetRuntimeConfigValue(text, key);
}

using ValueCache =
    std::map<std::string, runtime::RuntimeConfigValue, std::less<>>;

class Reader {
 public:
  explicit Reader(std::string_view text, ValueCache* cache = nullptr)
      : text_(text), cache_(cache != nullptr ? cache : &own_) {}
  Reader(const Reader&) = delete;
  Reader& operator=(const Reader&) = delete;

  const runtime::RuntimeConfigValue& Get(std::string_view key) const {
    auto found = cache_->find(key);
    if (found == cache_->end()) {
      found = cache_
                  ->emplace(std::string(key),
                            runtime::GetRuntimeConfigValue(text_, key))
                  .first;
    }
    return found->second;
  }

 private:
  std::string_view text_;
  mutable ValueCache own_;
  ValueCache* cache_;
};

std::string DevicePreset(const Reader& file) {
  for (const std::string_view key : {kDeviceKey, kDeviceTypeKey}) {
    if (const runtime::RuntimeConfigValue& device = file.Get(key);
        device.found) {
      return device.value;
    }
  }
  if (const runtime::RuntimeConfigValue& playability =
          file.Get(kPlayabilityKey);
      playability.found) {
    const bool desktop = playability.value != "0" &&
                         playability.value != "off" &&
                         playability.value != "false";
    return desktop ? "pc-windows-11" : "mobile-pixel-7";
  }
  return {};
}

bool HasYamlContent(std::string_view text) {
  std::size_t start = 0;
  while (start < text.size()) {
    const std::size_t end = std::min(text.find('\n', start), text.size());
    const std::size_t first = text.find_first_not_of(" \t\r", start);
    if (first < end && text[first] != '#') {
      return true;
    }
    start = end + 1;
  }
  return false;
}

std::string WithoutEmptyMapping(std::string_view text) {
  std::string kept;
  bool dropped = false;
  std::size_t start = 0;
  while (start < text.size()) {
    const std::size_t end = std::min(text.find('\n', start), text.size());
    std::string_view line = text.substr(start, end - start);
    const std::size_t first = line.find_first_not_of(" \t\r");
    const std::size_t last = line.find_last_not_of(" \t\r");
    if (first == std::string_view::npos || line[first] == '#') {
      kept.append(text.substr(start, std::min(end + 1, text.size()) - start));
    } else if (!dropped && line.substr(first, last - first + 1) == "{}") {
      dropped = true;
    } else {
      return std::string(text);
    }
    start = end + 1;
  }
  return kept;
}

bool PresetInput(const Reader& file, std::string_view key) {
  const std::string preset = DevicePreset(file);
  const runtime::DeviceProfile* profile = runtime::FindDeviceProfile(
      preset.empty() ? runtime::kDefaultDeviceProfileName
                     : std::string_view(preset));
  if (profile == nullptr) {
    return false;
  }
  return key == kTouchKey   ? profile->touch_enabled
         : key == kMouseKey ? profile->mouse_enabled
                            : profile->keyboard_enabled;
}

bool DeviceInput(const Reader& file, std::string_view key) {
  if (const runtime::RuntimeConfigValue& value = file.Get(key); value.found) {
    return value.value == "true";
  }
  if (key == kTouchKey) {
    if (const runtime::RuntimeConfigValue& value =
            file.Get(kTouchKeyWithoutDevice);
        value.found) {
      return value.value == "true";
    }
  }
  return PresetInput(file, key);
}

template <typename Step>
runtime::RuntimeConfigEdit Then(runtime::RuntimeConfigEdit edit, Step step) {
  return edit ? step(edit.text) : edit;
}

runtime::RuntimeConfigEdit Unchanged(std::string_view text) {
  return {std::string(text), {}};
}

runtime::RuntimeConfigEdit UnsetIfSet(std::string_view text,
                                      std::string_view key) {
  return Get(text, key).found ? runtime::UnsetRuntimeConfigValue(text, key)
                              : Unchanged(text);
}

runtime::RuntimeConfigEdit ToDeviceBlock(std::string_view text) {
  if (Get(text, kDeviceTypeKey).found) {
    return Unchanged(text);
  }
  const std::string preset = DevicePreset(Reader(text));
  const runtime::RuntimeConfigValue touch = Get(text, kTouchKeyWithoutDevice);
  runtime::RuntimeConfigEdit edit = runtime::SetRuntimeConfigString(
      text, kDeviceTypeKey,
      preset.empty() ? runtime::kDefaultDeviceProfileName
                     : std::string_view(preset));
  if (touch.found) {
    edit = Then(std::move(edit), [&touch](std::string_view moved) {
      return Then(runtime::SetRuntimeConfigString(moved, kTouchKey, touch.value),
                  [](std::string_view current) {
                    return runtime::UnsetRuntimeConfigValue(
                        current, kTouchKeyWithoutDevice);
                  });
    });
  }
  return Then(std::move(edit), [](std::string_view current) {
    return UnsetIfSet(current, kPlayabilityKey);
  });
}

runtime::RuntimeConfigEdit SetDevicePreset(std::string_view text,
                                           std::string_view value) {
  const std::string_view key =
      Get(text, kDeviceTypeKey).found ? kDeviceTypeKey : kDeviceKey;
  runtime::RuntimeConfigEdit edit = Unchanged(text);
  for (const std::string_view dropped :
       {kPlayabilityKey, kTouchKeyWithoutDevice, kTouchKey, kMouseKey,
        kKeyboardKey}) {
    edit = Then(std::move(edit), [dropped](std::string_view current) {
      return UnsetIfSet(current, dropped);
    });
  }
  return Then(std::move(edit), [key, value](std::string_view current) {
    return runtime::SetRuntimeConfigString(current, key, value);
  });
}

std::string VrMode(const Reader& file) {
  if (const runtime::RuntimeConfigValue& mode = file.Get(kVrModeKey);
      mode.found) {
    return mode.value;
  }
  if (const runtime::RuntimeConfigValue& enabled = file.Get(kVrEnabledKey);
      enabled.found) {
    return enabled.value == "true" ? "on" : "off";
  }
  return {};
}

runtime::RuntimeConfigEdit SetVrMode(std::string_view text,
                                     std::string_view value) {
  return Then(UnsetIfSet(text, kVrEnabledKey),
              [value](std::string_view current) {
                return value.empty()
                           ? UnsetIfSet(current, kVrModeKey)
                           : runtime::SetRuntimeConfigString(
                                 current, kVrModeKey, value);
              });
}

std::string ProxyValue(const Reader& file) {
  const runtime::RuntimeConfigValue& host = file.Get(kProxyHostKey);
  const runtime::RuntimeConfigValue& port = file.Get(kProxyPortKey);
  return host.found && port.found ? host.value + ":" + port.value
                                  : std::string();
}

runtime::RuntimeConfigEdit SetProxy(std::string_view text,
                                    std::string_view value) {
  if (value.empty()) {
    runtime::RuntimeConfigEdit edit = Unchanged(text);
    for (const std::string_view dropped :
         {kProxyHostKey, kProxyPortKey, kProxySchemeKey, kProxyUsernameKey,
          kProxyPasswordKey}) {
      edit = Then(std::move(edit), [dropped](std::string_view current) {
        return UnsetIfSet(current, dropped);
      });
    }
    return edit;
  }
  const std::size_t colon = value.rfind(':');
  if (colon == std::string_view::npos || colon == 0 ||
      colon + 1 == value.size()) {
    return {{}, "Write the proxy as host:port, like 127.0.0.1:8080"};
  }
  return Then(runtime::SetRuntimeConfigString(text, kProxyHostKey,
                                              value.substr(0, colon)),
              [value, colon](std::string_view current) {
                return runtime::SetRuntimeConfigString(
                    current, kProxyPortKey, value.substr(colon + 1));
              });
}

runtime::RuntimeConfigEdit SetProxyLogin(std::string_view text,
                                         std::string_view username) {
  if (username.empty()) {
    return Then(UnsetIfSet(text, kProxyUsernameKey),
                [](std::string_view current) {
                  return UnsetIfSet(current, kProxyPasswordKey);
                });
  }
  return Then(runtime::SetRuntimeConfigString(text, kProxyUsernameKey,
                                              username),
              [](std::string_view current) {
                return Get(current, kProxyPasswordKey).found
                           ? Unchanged(current)
                           : runtime::SetRuntimeConfigString(
                                 current, kProxyPasswordKey, "");
              });
}

bool IsDeviceDetail(std::string_view key) {
  return key.substr(0, 7) == "device." && key != kDeviceTypeKey &&
         key != kTouchKey;
}

runtime::RuntimeConfigEdit SetTouchInput(std::string_view text,
                                         std::string_view value) {
  if (Get(text, kDeviceKey).found || Get(text, kDeviceTypeKey).found) {
    return Then(ToDeviceBlock(text), [value](std::string_view block) {
      return runtime::SetRuntimeConfigString(block, kTouchKey, value);
    });
  }
  return runtime::SetRuntimeConfigString(text, kTouchKeyWithoutDevice, value);
}

class JsonSyntaxProbe final : public nlohmann::json_sax<nlohmann::json> {
 public:
  bool null() override { return true; }
  bool boolean(bool) override { return true; }
  bool number_integer(number_integer_t) override { return true; }
  bool number_unsigned(number_unsigned_t) override { return true; }
  bool number_float(number_float_t, const string_t&) override { return true; }
  bool string(string_t&) override { return true; }
  bool binary(binary_t&) override { return true; }
  bool start_object(std::size_t) override { return Enter(); }
  bool key(string_t& name) override {
    if (depth_ == 1 && !names_.insert(name).second && !repeated.has_value()) {
      repeated = name;
    }
    return true;
  }
  bool end_object() override { return Leave(); }
  bool start_array(std::size_t) override { return Enter(); }
  bool end_array() override { return Leave(); }
  bool parse_error(std::size_t position, const std::string&,
                   const nlohmann::detail::exception&) override {
    failed = true;
    fault = position;
    return false;
  }

  bool failed = false;
  std::size_t fault = 0;
  std::optional<std::string> repeated;

 private:
  bool Enter() {
    ++depth_;
    return true;
  }
  bool Leave() {
    --depth_;
    return true;
  }

  std::size_t depth_ = 0;
  std::set<std::string> names_;
};

JsonSyntaxProbe ProbeJson(std::string_view text) {
  JsonSyntaxProbe probe;
  nlohmann::json::sax_parse(text, &probe, nlohmann::json::input_format_t::json,
                            true, true);
  return probe;
}

TextPosition FaultPosition(const JsonSyntaxProbe& probe,
                           std::string_view text) {
  const std::size_t end =
      probe.fault == 0 ? 0 : std::min(probe.fault - 1, text.size());
  TextPosition position;
  for (std::size_t index = 0; index < end; ++index) {
    const char character = text[index];
    const bool lone_return =
        character == '\r' &&
        (index + 1 == text.size() || text[index + 1] != '\n');
    if (character == '\n' || lone_return) {
      ++position.line;
      position.column = 1;
    } else if ((static_cast<unsigned char>(character) & 0xC0) != 0x80) {
      ++position.column;
    }
  }
  return position;
}

std::string FaultMessage(const TextPosition& position) {
  return "Not valid JSON at line " + std::to_string(position.line) +
         ", column " + std::to_string(position.column);
}

std::string Quoted(std::string_view name) {
  return "\"" + std::string(name) + "\"";
}

}

std::string FFlagsContentError(std::string_view text) {
  const JsonSyntaxProbe probe = ProbeJson(text);
  if (probe.failed) {
    return FaultMessage(FaultPosition(probe, text));
  }
  const nlohmann::json values =
      nlohmann::json::parse(text, nullptr, false, true);
  if (!values.is_object()) {
    return "fflags.json must be one JSON object, like "
           "{ \"FFlagName\": \"True\" }";
  }
  if (probe.repeated.has_value()) {
    return Quoted(*probe.repeated) + " is listed twice";
  }
  for (const auto& [name, value] : values.items()) {
    if (name.empty()) {
      return "A flag has an empty name";
    }
    if (!value.is_string() && !value.is_boolean() &&
        !value.is_number_integer()) {
      return Quoted(name) +
             ": the value must be text, true or false, or a whole number";
    }
  }
  return {};
}

namespace {

bool IsUtf8Text(std::string_view text) {
  std::size_t index = 0;
  while (index < text.size()) {
    const unsigned char lead = static_cast<unsigned char>(text[index]);
    if (lead == 0) {
      return false;
    }
    if (lead < 0x80) {
      ++index;
      continue;
    }
    std::size_t length = 0;
    char32_t point = 0;
    char32_t least = 0;
    if ((lead & 0xE0) == 0xC0) {
      length = 2;
      point = lead & 0x1F;
      least = 0x80;
    } else if ((lead & 0xF0) == 0xE0) {
      length = 3;
      point = lead & 0x0F;
      least = 0x800;
    } else if ((lead & 0xF8) == 0xF0) {
      length = 4;
      point = lead & 0x07;
      least = 0x10000;
    } else {
      return false;
    }
    if (text.size() - index < length) {
      return false;
    }
    for (std::size_t offset = 1; offset < length; ++offset) {
      const unsigned char next =
          static_cast<unsigned char>(text[index + offset]);
      if ((next & 0xC0) != 0x80) {
        return false;
      }
      point = (point << 6) | (next & 0x3F);
    }
    if (point < least || point > 0x10FFFF ||
        (point >= 0xD800 && point <= 0xDFFF)) {
      return false;
    }
    index += length;
  }
  return true;
}

}

bool IsRobloxSettingKey(std::string_view key) {
  return key.substr(0, kRobloxKeyPrefix.size()) == kRobloxKeyPrefix;
}

const std::vector<SettingsPage>& SettingsPages() {
  static std::vector<SettingsPage> built = {
      {"game",
       "Game",
       "melon-game-symbolic",
       "Display & input",
       {
           {"Window",
            {
                {"window.width", "Width",
                 "Starting width, in desktop units.", SettingKind::kNumber,
                 {}, "1280", {}, 1, 16384, 1},
                {"window.height", "Height",
                 "Starting height, in desktop units.", SettingKind::kNumber,
                 {}, "720", {}, 1, 16384, 1},
                {"window.title", "Title", "", SettingKind::kText, {},
                 "Roblox", {}},
                {"window.high_dpi",
                 "High-DPI rendering",
                 "Render at the display's full pixel density. Sharper, but "
                 "slower.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                RobloxToggle("roblox.Fullscreen", "Fullscreen", "", "false"),
                RobloxToggle("roblox.StartMaximized", "Start maximized", "",
                              "true"),
                RobloxText("roblox.StartScreenPosition",
                            "Start window position", "X, Y, like 20, 20.",
                            "20, 20", "Vector2"),
                RobloxText("roblox.StartScreenSize", "Start window size",
                            "X, Y, like 800, 600.", "800, 600", "Vector2"),
            }},
           {"Roblox menus",
            {
                {"appearance.theme",
                 "Theme",
                 "Roblox account uses the theme saved on your account.",
                 SettingKind::kChoice,
                 {
                     {"roblox", "Roblox account"},
                     {"system", "Follow system"},
                     {"light", "Light"},
                     {"dark", "Dark"},
                 },
                 "roblox",
                 {}},
                RobloxToggle("roblox.AllTutorialsDisabled",
                              "Disable tutorials", "", "false"),
            }},
           {"Roblox chat and people",
            {
                RobloxToggle("roblox.ChatVisible", "Show chat", "", "false"),
                RobloxToggle("roblox.PlayerListVisible", "Show player list",
                              "", "false"),
                RobloxToggle("roblox.PlayerNamesEnabled", "Show player names",
                              "", "true"),
                RobloxToggle("roblox.BadgeVisible", "Show badges", "",
                              "true"),
                RobloxChoice("roblox.PeoplePageLayout", "People page layout",
                              "", {{"0", "Cards"}, {"1", "List"}}, "0"),
                RobloxToggle("roblox.ChatTranslationEnabled", "Translate chat",
                              "", "true"),
                RobloxToggle("roblox.ChatTranslationToggleEnabled",
                              "Translate chat button", "", "false"),
                RobloxText("roblox.ChatTranslationLocale",
                            "Chat translation language",
                            "A locale code, like en_us.", "en_us", "string"),
            }},
           {"Leaving a game",
            {
                {"window.close_on_leave",
                 "Close Melon",
                 "Instead of going back to the Roblox home screen. Switching "
                 "games does not count.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
            }},
       }},
      {"graphics",
       "Graphics",
       "melon-display-symbolic",
       "Display & input",
       {
           {"Rendering",
            {
                {"graphics.backend",
                 "Graphics backend",
                 "Use OpenGL if your GPU has no working Vulkan driver.",
                 SettingKind::kChoice,
                 {
                     {"direct-vulkan", "Vulkan"},
                     {"opengl", "OpenGL"},
                     {"angle-vulkan", "ANGLE on Vulkan"},
                     {"zink", "OpenGL on Vulkan (Zink)"},
                     {"lavapipe", "Vulkan software (Lavapipe)"},
                     {"angle-swiftshader", "ANGLE SwiftShader (software)"},
                 },
                 "direct-vulkan",
                 {
                     {"vulkan", "direct-vulkan"},
                     {"native-vulkan", "direct-vulkan"},
                     {"system", "opengl"},
                     {"gles", "opengl"},
                     {"opengl-zink", "zink"},
                     {"vulkan-lavapipe", "lavapipe"},
                     {"software-vulkan", "lavapipe"},
                 }},
                {"graphics.frame_rate_limit",
                 "Frame rate cap",
                 "Leave blank to use the Roblox default.",
                 SettingKind::kText,
                 {},
                 "",
                 {}},
                {"graphics.quality_level",
                 "Graphics quality",
                 "Auto lets Roblox choose a quality level.",
                 SettingKind::kSlider,
                 {},
                 "0",
                 {},
                 0,
                 21,
                 1,
                 "Auto"},
                                {"graphics.render_width",
                 "Render width",
                 "Internal render width in pixels; 0 uses the window width. Lower renders are faster and softer. Requires a restart.",
                 SettingKind::kText,
                 {},
                 "0",
                 {}},
                {"graphics.render_height",
                 "Render height",
                 "Internal render height in pixels; 0 uses the window height. Lower renders are faster and softer. Requires a restart.",
                 SettingKind::kText,
                 {},
                 "0",
                 {}},
            }},
           {"Roblox graphics",
            {
                RobloxChoice("roblox.GraphicsOptimizationMode",
                              "Optimization mode", "",
                              {{"0", "Performance"},
                               {"1", "Balanced"},
                               {"2", "Quality"}},
                              "1"),
                RobloxToggle("roblox.MaxQualityEnabled", "Max quality", "",
                              "false"),
            }},
       }},
      {"input",
       "Input",
       "melon-keyboard-symbolic",
       "Display & input",
       {
           {"Mouse and touch",
            {
                {"input.raw_mouse",
                 "Raw mouse input",
                 "Turn on if first-person aiming feels too slow or too fast "
                 "with fractional display scaling.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                {"input.system_cursor",
                 "System cursor",
                 "Use your desktop's arrow, hand and text cursors instead of "
                 "Roblox's.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                {kTouchKey,
                 "Touch input",
                 "Turn on for a touch screen or tablet.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                {"input.hardware_cursor",
                 "Desktop-drawn game cursor",
                 "For desktop cursor effects, like Hyprland cursor plugins. "
                 "Your desktop draws a game's own mouse cursor instead of "
                 "Roblox. Most people should leave this off.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
            },
            {},
            {},
            false,
            {},
            3},
           {"Roblox controls",
            {
                RobloxText("roblox.MouseSensitivity", "Mouse sensitivity",
                            "Any decimal, like 0.245. First-person and "
                            "third-person sensitivity are set to the same "
                            "value.",
                            "0.25", "float"),
                RobloxText("roblox.GamepadCameraSensitivity",
                            "Gamepad sensitivity", "Any decimal, like 0.2.",
                            "0.2", "float"),
                RobloxToggle("roblox.CameraYInverted", "Invert camera Y", "",
                               "false"),
                RobloxChoice("roblox.ControlMode", "Shift lock switch", "",
                              {{"0", "Off"}, {"1", "On"}}, "0"),
                RobloxChoice("roblox.ComputerCameraMovementMode",
                              "PC camera mode", "",
                              {{"0", "Default"},
                               {"1", "Classic"},
                               {"2", "Follow"},
                               {"3", "Orbital"},
                               {"4", "Camera toggle"}},
                              "0"),
                RobloxChoice("roblox.TouchCameraMovementMode",
                              "Touch camera mode", "",
                              {{"0", "Default"},
                               {"1", "Classic"},
                               {"2", "Follow"},
                               {"3", "Orbital"}},
                              "0"),
                RobloxChoice("roblox.CameraMode", "Legacy camera mode", "",
                              {{"0", "Default"},
                               {"1", "Classic"},
                               {"2", "Follow"}},
                              "0"),
                RobloxChoice("roblox.ComputerMovementMode",
                              "PC movement mode", "",
                              {{"0", "Default"},
                               {"1", "Keyboard + mouse"},
                               {"2", "Click to move"}},
                              "0"),
                RobloxChoice("roblox.TouchMovementMode", "Touch movement mode",
                              "",
                              {{"0", "Default"},
                               {"1", "Thumbstick"},
                               {"2", "D-pad"},
                               {"3", "Thumbpad"},
                               {"4", "Click to move"},
                               {"5", "Dynamic thumbstick"}},
                              "0"),
                RobloxText("roblox.HapticStrength", "Haptic strength",
                            "Any decimal, like 1.", "1", "float"),
            }},
           {"Device",
            {
                {kDeviceKey,
                 "Device",
                 "What Roblox is told it runs on. Phone and console get "
                 "their own menus and controls.",
                 SettingKind::kChoice,
                 {
                     {"pc-windows-11", "PC"},
                     {"mobile-pixel-7", "Phone"},
                     {"console-ps5", "Console"},
                 },
                 "pc-windows-11",
                 {
                     {"pc", "pc-windows-11"},
                     {"mobile", "mobile-pixel-7"},
                     {"console", "console-ps5"},
                 }},
                {kMouseKey, "Mouse", "Off hides the mouse from Roblox.",
                 SettingKind::kToggle, {}, "true", {}},
                {kKeyboardKey, "Keyboard",
                 "Off hides the keyboard from Roblox.", SettingKind::kToggle,
                 {}, "true", {}},
            }},
       }},
      {"appearance",
       "Appearance",
       "melon-look-symbolic",
       "Customize",
       {
           {"Font",
            {
                {"font",
                 "Font",
                 "",
                 SettingKind::kFont,
                 {},
                 "",
                 {}},
            },
            {},
            {},
            false,
            "One font for Roblox's menus and games. Emoji and other scripts "
            "keep Roblox's fonts. A new pick shows the next time Melon "
            "starts."},
           {"Cursors",
            {
                {"cursor",
                 "Cursors",
                 "",
                 SettingKind::kCursor,
                 {},
                 "",
                 {}},
            },
            {},
            {},
            false,
            "Click one to pick a PNG, right-click it for Roblox's. A new pick "
            "shows the next time Melon starts."},
           {"Launcher",
            {
                                                {"launcher.window_opacity",
                 "Window opacity",
                 "Below 100 your desktop shows through this window.",
                 SettingKind::kNumber,
                 {},
                 "100",
                 {},
                 50,
                 100,
                 5},
            },
            {},
            {},
            false,
            "Custom shows your picture, darkened on the left so the text "
            "stays readable. Without a picture it is Off."},
           {"Roblox interface",
            {
                RobloxChoice("roblox.PreferredTextSize", "Text size", "",
                              {{"1", "Medium"},
                               {"2", "Large"},
                               {"3", "Larger"},
                               {"4", "Largest"}},
                              "1"),
                RobloxText("roblox.PreferredTransparency",
                            "Background transparency",
                            "1 is Roblox's default; 0 makes backgrounds fully "
                            "opaque.",
                            "1", "float"),
                RobloxText("roblox.UIScaleMultiplierHundredths", "UI scale",
                            "In hundredths; 0 keeps the default scale.",
                            "0", "int"),
                RobloxToggle("roblox.ReducedMotion", "Reduce motion", "",
                              "false"),
                RobloxToggle("roblox.ReadAloud", "Read aloud", "", "false"),
                RobloxToggle("roblox.UiNavigationKeyBindEnabled",
                              "Keyboard navigation", "", "true"),
            }},
       }},
      {"sounds",
       "Sounds",
       "melon-music-symbolic",
       "Customize",
       {
           {"Character sounds",
            {
                {"sound_death", "Death", "", SettingKind::kSound, {}, "", {}},
                {"sound_jump", "Jump", "", SettingKind::kSound, {}, "", {}},
                {"sound_landing", "Landing", "", SettingKind::kSound, {}, "", {}},
                {"sound_footsteps", "Footsteps", "", SettingKind::kSound, {}, "", {}},
                {"sound_falling", "Falling", "", SettingKind::kSound, {}, "", {}},
                {"sound_swimming", "Swimming", "", SettingKind::kSound, {}, "", {}},
                {"sound_getting_up", "Getting up", "", SettingKind::kSound, {}, "", {}},
                {"sound_splash", "Splash", "", SettingKind::kSound, {}, "", {}},
            },
            {},
            {},
            false,
            "Pick an OGG, MP3 or WAV for any of these. A new pick plays the "
            "next time Melon starts. Games that bring their own sounds "
            "keep them."},
       }},
      {"files",
       "Files",
       "melon-folder-symbolic",
       "Customize",
       {
           {"Custom files",
            {
                {"assets.overlay",
                 "Custom assets",
                 "Use the cursors, fonts and sounds in the asset folder.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"assets.texture_overrides",
                 "Texture overrides",
                 "Use the replacement PNGs in the textures folder.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"asset_folder",
                 "Open asset folder",
                 "Cursors, fonts and sounds, laid out like Roblox's "
                 "content folder.",
                 SettingKind::kFolder,
                 {},
                 "",
                 {}},
                {"textures_folder",
                 "Open textures folder",
                 "Replacement textures, named by the texture they replace.",
                 SettingKind::kFolder,
                 {},
                 "",
                 {}},
            }},
       }},
      {"audio",
       "Audio",
       "melon-sound-symbolic",
       "System",
       {
           {"Devices",
            {
                {"audio.output_device",
                 "Output device",
                 "",
                 SettingKind::kDevice,
                 {{"default", "System default"}},
                 "default",
                 {}},
                {"audio.input_device",
                 "Input device",
                 "Off keeps the microphone closed.",
                 SettingKind::kDevice,
                 {{"default", "System default"}, {"disabled", "Off"}},
                 "default",
                 {}},
            }},
           {"Roblox volume",
            {
                RobloxText("roblox.MasterVolume", "Master volume",
                            "0 to 1, like 0.15.", "1", "float"),
                RobloxText("roblox.MasterVolumeStudio", "Studio volume",
                            "0 to 1.", "1", "float"),
                RobloxText("roblox.PartyVoiceVolume", "Party voice volume",
                            "0 to 1.", "1", "float"),
                RobloxText("roblox.VoiceChatVolume", "Voice chat volume",
                            "0 to 1.", "1", "float"),
            }},
       }},
      {"discord",
       "Discord",
       "melon-discord-symbolic",
       "Integrations",
       {
           {"Rich Presence",
            {
                {"integrations.discord_rpc.enabled",
                 "Show activity in Discord",
                 "Never signs in to Discord or reads an account token.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"integrations.discord_rpc.show_place_name",
                 "Show the experience name", "", SettingKind::kToggle, {},
                 "true", {}},
                {"integrations.discord_rpc.show_elapsed_time",
                 "Show elapsed time", "", SettingKind::kToggle, {}, "true",
                 {}},
                {"integrations.discord_rpc.app",
                 "Discord app",
                 "Roblox shows your activity as Roblox itself.",
                 SettingKind::kChoice,
                 {{"melon", "Melon"}, {"roblox", "Roblox"}},
                 "melon",
                 {}},
                {"integrations.discord_rpc.application_id",
                 "Application ID", "", SettingKind::kText, {}, "", {}},
            },
            {},
            {},
            false,
            "Empty Application ID uses the Discord app picked above."},
           {"Join button",
            {
                {"integrations.discord_rpc.join.enabled",
                 "Let friends join",
                 "Adds a button that opens the experience you are in.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"integrations.discord_rpc.join.public_servers_only",
                 "Public servers only",
                 "Never share a private or reserved server.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"integrations.discord_rpc.join.button_label",
                 "Button label", "", SettingKind::kText, {}, "Join Server",
                 {}},
            }},
           {"Text",
            {
                {"integrations.discord_rpc.text.title", "Title", "",
                 SettingKind::kText, {}, "Roblox", {}},
                {"integrations.discord_rpc.text.playing", "Playing", "",
                 SettingKind::kText, {}, "Playing {place_name}", {}},
                {"integrations.discord_rpc.text.state", "Second line", "",
                 SettingKind::kText, {}, "by {creator_name}", {}},
                {"integrations.discord_rpc.text.browsing", "Browsing", "",
                 SettingKind::kText, {}, "Browsing experiences", {}},
                {"integrations.discord_rpc.text.joining", "Joining", "",
                 SettingKind::kText, {}, "Joining an experience", {}},
                {"integrations.discord_rpc.text.unknown_place",
                 "Unknown experience", "", SettingKind::kText, {},
                 "Unknown experience", {}},
            },
            {},
            {},
            false,
            "{place_name}, {creator_name} and {place_icon} are filled in "
            "from the experience. A line whose value is missing is left "
            "out."},
           {"Images",
            {
                {"integrations.discord_rpc.images.large", "Large image", "",
                 SettingKind::kText, {}, "{place_icon}", {}},
                {"integrations.discord_rpc.images.large_text",
                 "Large image text", "", SettingKind::kText, {},
                 "{place_name}", {}},
                {"integrations.discord_rpc.images.small", "Small image", "",
                 SettingKind::kText, {}, "roblox_small", {}},
                {"integrations.discord_rpc.images.small_text",
                 "Small image text", "", SettingKind::kText, {}, "Roblox",
                 {}},
            },
            {},
            {},
            false,
            "An image key from the Discord app, or {place_icon} for the "
            "experience's icon. The text shows on hover and can use "
            "{place_name}."},
       }},
      {"advanced",
       "Advanced",
       "melon-system-symbolic",
       "Other",
       {
           {"Fast flags",
            {
                {"fflags",
                 "FFlag overrides",
                 "Turn Roblox's hidden settings on and off, and keep sets "
                 "of them as presets.",
                 SettingKind::kEditor,
                 {},
                 "",
                 {}},
            }},
           {"Updates",
            {
                {"updates.automatic",
                 "Update Roblox automatically",
                 "The launcher installs new Roblox builds when it opens, never "
                 "while you play. Off keeps the build you have, and Roblox stops "
                 "old builds from joining after a while.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"updates.source",
                 "Download source",
                 "Both pick the same sources for now.",
                 SettingKind::kChoice,
                 {
                     {"github", "GitHub"},
                     {"apk-pure", "APKPure"},
                     {"auto", "Automatic"},
                 },
                 "github",
                 {}},
            }},
           {"Device identity",
            {
                {"device.platform", "Platform", "", SettingKind::kText, {},
                 "", {}},
                {"device.name", "Device name", "", SettingKind::kText, {},
                 "", {}},
                {"device.manufacturer", "Manufacturer", "",
                 SettingKind::kText, {}, "", {}},
                {"device.model", "Model", "", SettingKind::kText, {}, "",
                 {}},
                {"device.brand", "Brand", "", SettingKind::kText, {}, "",
                 {}},
                {"device.code", "Device code", "", SettingKind::kText, {},
                 "", {}},
                {"device.sku", "SKU", "", SettingKind::kText, {}, "", {}},
                {"device.soc_model", "Chip", "", SettingKind::kText, {}, "",
                 {}},
            },
            "Custom device identity",
            "What the device reports about itself. Empty fields use the "
            "device preset's values."},
           {"Sign-in",
            {
                {"auth.use_libsecret",
                 "Keep the sign-in in the keyring",
                 "Saves the Roblox sign-in with libsecret, such as GNOME "
                 "Keyring or KWallet, instead of a private file. Applies the "
                 "next time Melon starts. Turning it off signs you out.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
            }},
           {"Runtime",
            {
                {"runtime.headless",
                 "Start without a window",
                 "For testing. The game cannot be seen or played while this "
                 "is on.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                {"runtime.roblox_library", "Roblox library (libroblox.so)",
                 "", SettingKind::kFile, {}, "", {}},
            },
            {},
            {},
            false,
            "Leave the Roblox library empty to run the verified build "
            "Melon downloads."},
           {"Roblox debugging",
            {
                RobloxToggle("roblox.PerformanceStatsVisible",
                              "Performance stats", "", "false"),
                RobloxToggle("roblox.OnScreenProfilerEnabled",
                              "On-screen profiler", "", "false"),
                RobloxToggle("roblox.MicroProfilerWebServerEnabled",
                              "MicroProfiler web server", "", "false"),
                RobloxText("roblox.RCCProfilerRecordFrameRate",
                            "RCC profiler frame rate", "Whole number, like 1.",
                            "1", "int"),
                RobloxText("roblox.RCCProfilerRecordTimeFrame",
                            "RCC profiler time frame", "Whole number, like 1.",
                            "1", "int"),
                RobloxText("roblox.PlayerHeight", "Player height",
                            "Player height in studs.", "5.7", "float"),
            }},
           {"Launcher",
            {
                                {"launcher.after_play",
                 "After Play",
                 "What the launcher does once the game window shows. Without a "
                 "tray, Minimize to tray minimizes.",
                 SettingKind::kChoice,
                 {
                     {"keep", "Stay open"},
                     {"minimize", "Minimize to tray"},
                     {"close", "Close"},
                 },
                 "keep",
                 {}},
                {"launcher.reopen_after_game",
                 "Reopen when the game closes",
                 "Brings the launcher back once the game ends, crashes "
                 "included.",
                 SettingKind::kToggle,
                 {},
                 "false",
                 {}},
                {"launcher.server_history",
                 "Servers to remember",
                 "Kept in servers.json in the state folder, with the codes "
                 "of private servers. Off keeps none and empties the list "
                 "when Melon next starts.",
                 SettingKind::kNumber,
                 {},
                 "20",
                 {},
                 0,
                 melon::session::kServerHistoryMax,
                 1,
                 "Off"},
                {"launcher.check_servers",
                 "Check servers on Rejoin",
                 "Asks Roblox, with your sign-in, whether a public server is "
                 "still running, and joins another one if it is gone.",
                 SettingKind::kToggle,
                 {},
                 "true",
                 {}},
                {"roblox_links",
                 "Open Roblox links",
                 "Play buttons and server links on the Roblox website open "
                 "Melon. Off gives them back to the desktop's default.",
                 SettingKind::kLinkHandler,
                 {},
                 "",
                 {}},
            }},
           {"Files",
            {
                {"roblox_cache",
                 "Clear Roblox cache",
                 "Downloaded game assets. Settings and sign-in are kept.",
                 SettingKind::kCache,
                 {},
                 "",
                 {}},
                {"config_folder",
                 "Open config folder",
                 "Where config.yaml and fflags.json are kept.",
                 SettingKind::kFolder,
                 {},
                 "",
                 {}},
            }},
       }},
      {"versions",
       "Versions",
       "melon-history-symbolic",
       "Other",
       {}},
      {"about",
       "About",
       "melon-info-symbolic",
       "Other",
       {
           {"Updates",
            {
                {"melon_release",
                 "Newest release",
                 "",
                 SettingKind::kMelonRelease,
                 {},
                 "",
                 {}},
                {"updates.melon",
                 "Install updates",
                 "Automatic updates an AppImage by itself. Off never checks "
                 "GitHub.",
                 SettingKind::kChoice,
                 {
                     {"auto", "Automatic"},
                     {"notify", "Tell me"},
                     {"off", "Off"},
                 },
                 "auto",
                 {}},
            }},
       }},
  };
  static const std::vector<SettingsPage> pages = MarkLive(std::move(built));
  return pages;
}

std::string NumberValue(double number, double step) {
  const int decimals =
      step > 0 && step < 1
          ? std::min(3, static_cast<int>(-std::floor(std::log10(step))))
          : 0;
  const double scale = std::pow(10.0, decimals);
  double rounded = std::round(number * scale) / scale;
  if (rounded == 0) {
    rounded = 0;
  }
  char text[64];
  const auto result = std::to_chars(text, text + sizeof(text), rounded,
                                    std::chars_format::fixed, decimals);
  std::string value(text, result.ptr);
  if (decimals > 0) {
    value.erase(value.find_last_not_of('0') + 1);
    if (value.back() == '.') {
      value.pop_back();
    }
  }
  return value;
}

std::size_t ChoiceIndex(const Setting& setting, std::string_view value) {
  if (value.empty()) {
    value = setting.default_value;
  }
  for (const auto& [alias, choice] : setting.aliases) {
    if (value == alias) {
      value = choice;
    }
  }
  for (std::size_t index = 0; index < setting.choices.size(); ++index) {
    if (setting.choices[index].value == value) {
      return index;
    }
  }
  return kNoChoice;
}

std::vector<DeviceChoice> DeviceChoices(const Setting& setting,
                                        const std::vector<std::string>& devices,
                                        std::string_view value) {
  std::vector<DeviceChoice> choices;
  for (const SettingChoice& choice : setting.choices) {
    choices.push_back({std::string(choice.value), std::string(choice.label)});
  }
  const auto listed = [&choices](std::string_view name) {
    return std::any_of(choices.begin(), choices.end(),
                       [name](const DeviceChoice& choice) {
                         return choice.value == name;
                       });
  };
  for (const std::string& device : devices) {
    if (device.empty() || listed(device) ||
        std::count(devices.begin(), devices.end(), device) != 1) {
      continue;
    }
    choices.push_back({device, device});
  }
  if (value.empty()) {
    value = setting.default_value;
  }
  if (listed(value)) {
    return choices;
  }
  constexpr std::string_view kNumberPrefix = "id:";
  const std::string_view number =
      value.substr(std::min(kNumberPrefix.size(), value.size()));
  if (setting.key == "audio.input_device" &&
      value.substr(0, kNumberPrefix.size()) == kNumberPrefix &&
      !number.empty() &&
      number.find_first_not_of("0123456789") == std::string_view::npos) {
    choices.push_back(
        {std::string(value), "Device number " + std::string(number)});
    return choices;
  }
  const bool shared =
      std::find(devices.begin(), devices.end(), value) != devices.end();
  choices.push_back(
      {std::string(value),
       std::string(value) + (shared ? " (name not unique)" : " (not found)")});
  return choices;
}

bool ToggleState(const Setting& setting, std::string_view value) {
  return (value.empty() ? setting.default_value : value) == "true";
}

FrameRate ParseFrameRate(std::string_view value) {
  const runtime::FrameRatePolicy policy = runtime::ParseFrameRatePolicy(value);
  FrameRate rate;
  switch (policy.mode) {
    case runtime::FrameRateLimitMode::kDisplay:
      rate.mode = FrameRateMode::kDisplay;
      break;
    case runtime::FrameRateLimitMode::kUnlimited:
      rate.mode = FrameRateMode::kUnlimited;
      break;
    case runtime::FrameRateLimitMode::kFixed:
      rate.mode = FrameRateMode::kCustom;
      rate.custom = policy.fixed_fps;
      break;
    case runtime::FrameRateLimitMode::kUnmanaged:
    case runtime::FrameRateLimitMode::kInvalid:
      break;
  }
  return rate;
}

std::string FrameRateValue(const FrameRate& rate) {
  switch (rate.mode) {
    case FrameRateMode::kDisplay:
      return "display";
    case FrameRateMode::kUnlimited:
      return "unlimited";
    case FrameRateMode::kCustom:
      return std::to_string(rate.custom > 0 ? rate.custom
                                            : kDefaultCustomFrameRate);
    case FrameRateMode::kRoblox:
      break;
  }
  return {};
}

FrameRate FrameRateSettingState(const Setting& setting,
                                std::string_view value) {
  return ParseFrameRate(value.empty() ? setting.default_value : value);
}

std::string FrameRateSettingValue(const Setting& setting,
                                  const FrameRate& rate) {
  std::string value = FrameRateValue(rate);
  if (value.empty() && !setting.default_value.empty()) {
    return "-1";
  }
  return value;
}

SettingsDocument::SettingsDocument(std::filesystem::path config_file,
                                   std::filesystem::path android_data_root)
    : config_file_(std::move(config_file)),
      android_data_root_(std::move(android_data_root)) {}

bool SettingsDocument::Load(std::string* error) {
  const runtime::RuntimeConfigBootstrapResult ensured =
      runtime::EnsureRuntimeConfigFile(config_file_);
  if (!ensured) {
    *error = ensured.error;
    return false;
  }
  runtime::RuntimeConfigText read =
      runtime::ReadRuntimeConfigText(config_file_);
  if (!read) {
    *error = read.error;
    return false;
  }
  const runtime::RuntimeConfigValue probe =
      runtime::GetRuntimeConfigValue(read.text, "graphics.backend");
  if (!probe) {
    *error = probe.error;
    return false;
  }
  Replace(std::move(read.text));
  roblox_undo_.reset();
  roblox_error_.clear();
  if (!android_data_root_.empty()) {
    roblox_settings_ =
        runtime::ReadRobloxGlobalSettings(android_data_root_, &roblox_error_);
    if (!roblox_error_.empty()) {
      std::cerr << "  [launcher] cannot read Roblox settings: "
                << roblox_error_ << "\n";
    }
  }
  return true;
}

void SettingsDocument::Replace(std::string text) {
  text_ = std::move(text);
  values_.clear();
}

std::string SettingsDocument::Value(std::string_view key) const {
  if (IsRobloxSettingKey(key)) {
    const auto found =
        roblox_settings_.find(std::string(key.substr(kRobloxKeyPrefix.size())));
    return found != roblox_settings_.end() ? found->second.value
                                            : std::string();
  }
  const Reader file(text_, &values_);
  if (key == kTouchKey || key == kMouseKey || key == kKeyboardKey) {
    return DeviceInput(file, key) ? "true" : "false";
  }
  if (key == kDeviceKey) {
    return DevicePreset(file);
  }
  if (key == kVrModeKey) {
    return VrMode(file);
  }
  if (key == kProxyKey) {
    return ProxyValue(file);
  }
  return file.Get(key).value;
}

bool SettingsDocument::IsSet(std::string_view key) const {
  if (IsRobloxSettingKey(key)) {
    return roblox_settings_.find(
               std::string(key.substr(kRobloxKeyPrefix.size()))) !=
           roblox_settings_.end();
  }
  return Reader(text_, &values_)
      .Get(key == kProxyKey ? kProxyHostKey : key)
      .found;
}

bool SettingsDocument::Set(std::string_view key, std::string_view value,
                           std::string* error) {
  if (IsRobloxSettingKey(key)) {
    return SaveRoblox(key, value, error);
  }
  return Save(Edit(key, value, true), error);
}

bool SettingsDocument::SetText(std::string_view key, std::string_view value,
                               std::string* error) {
  if (IsRobloxSettingKey(key)) {
    return SaveRoblox(key, value, error);
  }
  return Save(Edit(key, value, false), error);
}

bool SettingsDocument::SaveRoblox(std::string_view key,
                                  std::string_view value,
                                  std::string* error) {
  const std::string_view name = key.substr(kRobloxKeyPrefix.size());
  const Setting* found_setting = nullptr;
  for (const SettingsPage& page : SettingsPages()) {
    for (const SettingsGroup& group : page.groups) {
      for (const Setting& setting : group.settings) {
        if (setting.key == key) {
          found_setting = &setting;
          break;
        }
      }
      if (found_setting != nullptr) break;
    }
    if (found_setting != nullptr) break;
  }
  if (found_setting == nullptr) {
    if (error != nullptr) {
      *error = "unknown Roblox setting: " + std::string(name);
    }
    return false;
  }
  std::vector<runtime::RobloxGlobalSettingUpdate> updates;
  updates.push_back({std::string(name),
                      std::string(found_setting->roblox_type),
                      std::string(value)});
  if (name == "MouseSensitivity") {
    const std::string pair = std::string(value) + ", " + std::string(value);
    updates.push_back({"MouseSensitivityFirstPerson", "Vector2", pair});
    updates.push_back({"MouseSensitivityThirdPerson", "Vector2", pair});
  }
  std::vector<runtime::RobloxGlobalSettingUpdate> previous;
  for (const runtime::RobloxGlobalSettingUpdate& update : updates) {
    const auto found = roblox_settings_.find(update.name);
    if (found == roblox_settings_.end()) {
      previous.clear();
      break;
    }
    previous.push_back(
        {update.name, found->second.type, found->second.value});
  }
  bool changed = false;
  std::string message;
  if (!runtime::WriteRobloxGlobalSettings(android_data_root_, updates, &changed,
                                           &message)) {
    if (error != nullptr) *error = message;
    return false;
  }
  std::string refresh_error;
  roblox_settings_ =
      runtime::ReadRobloxGlobalSettings(android_data_root_, &refresh_error);
  if (!changed) {
    return true;
  }
  if (!previous.empty()) {
    roblox_undo_ = std::move(previous);
  } else {
    roblox_undo_.reset();
  }
  undo_.reset();
  ++saved_changes_;
  return true;
}

std::string SettingsDocument::DefaultValue(const Setting& setting) const {
  if (setting.key == kTouchKey || setting.key == kMouseKey ||
      setting.key == kKeyboardKey) {
    return PresetInput(Reader(text_, &values_), setting.key) ? "true"
                                                             : "false";
  }
  return std::string(setting.default_value);
}

bool SettingsDocument::IsSwitchedOn(std::string_view key) const {
  for (const SettingsPage& page : SettingsPages()) {
    for (const SettingsGroup& group : page.groups) {
      for (const Setting& setting : group.settings) {
        if (setting.key == key && setting.kind == SettingKind::kToggle) {
          return ToggleState(setting, Value(key));
        }
      }
    }
  }
  return true;
}

bool SettingsDocument::IsActive(std::string_view key) const {
  if (key == kProxyKey && Value(kProxyKey).empty() &&
      IsSwitchedOn("network.use_system_proxy")) {
    return false;
  }
  if ((key == kProxySchemeKey || key == kProxyUsernameKey) &&
      !IsSet(kProxyKey)) {
    return false;
  }
  if (key == kProxyPasswordKey && Value(kProxyUsernameKey).empty()) {
    return false;
  }
  if ((key == "font" || key == "cursor") &&
      !IsSwitchedOn("assets.overlay")) {
    return false;
  }
  if (key.substr(0, 6) == "sound_" && !IsSwitchedOn("assets.overlay")) {
    return false;
  }
  if (key == "cursor" && IsSwitchedOn("input.system_cursor")) {
    return false;
  }
  if (key == "launcher.reopen_after_game") {
    const std::string after_play = Value("launcher.after_play");
    if (after_play.empty() || after_play == "keep") {
      return false;
    }
  }
  for (std::size_t dot = key.find('.'); dot != std::string_view::npos;
       dot = key.find('.', dot + 1)) {
    const std::string switch_key = std::string(key.substr(0, dot)) + ".enabled";
    if (switch_key == key) {
      break;
    }
    if (!IsSwitchedOn(switch_key)) {
      return false;
    }
  }
  return true;
}

std::string SettingsDocument::DefaultChoiceLabel(const Setting& setting) const {
  (void)setting;
  return {};
}

bool SettingsDocument::IsChanged(const Setting& setting) const {
  const std::string fallback = DefaultValue(setting);
  std::string value = Value(setting.key);
  if (value.empty()) {
    value = fallback;
  }
  switch (setting.kind) {
    case SettingKind::kToggle:
      return (value == "true") != (fallback == "true");
    case SettingKind::kChoice:
    case SettingKind::kDevice:
      return ChoiceIndex(setting, value) != ChoiceIndex(setting, fallback);
    case SettingKind::kFrameRate: {
      const FrameRate now = ParseFrameRate(value);
      const FrameRate then = ParseFrameRate(fallback);
      return now.mode != then.mode ||
             (now.mode == FrameRateMode::kCustom && now.custom != then.custom);
    }
    case SettingKind::kNumber: {
      const auto number = [](const std::string& text) {
        double parsed = 0;
        std::from_chars(text.data(), text.data() + text.size(), parsed);
        return parsed;
      };
      return number(value) != number(fallback);
    }
    case SettingKind::kText:
    case SettingKind::kPassword:
    case SettingKind::kFile:
      return value != fallback;
    case SettingKind::kEditor:
    case SettingKind::kFolder:
    case SettingKind::kCache:
    case SettingKind::kMelonRelease:
    case SettingKind::kFont:
    case SettingKind::kCursor:
    case SettingKind::kSound:
    case SettingKind::kLinkHandler:
      return false;
  }
  return false;
}

bool SettingsDocument::Reset(const Setting& setting, std::string* error) {
  if (setting.key == kTouchKey || setting.key == kMouseKey ||
      setting.key == kKeyboardKey) {
    runtime::RuntimeConfigEdit edit =
        UnsetIfSet(WithoutEmptyMapping(text_), setting.key);
    if (setting.key == kTouchKey) {
      edit = Then(std::move(edit), [](std::string_view current) {
        return UnsetIfSet(current, kTouchKeyWithoutDevice);
      });
    }
    return Save(std::move(edit), error);
  }
  if (setting.key == kDeviceKey || IsRobloxSettingKey(setting.key)) {
    return Set(setting.key, setting.default_value, error);
  }
  return Set(setting.key, "", error);
}

runtime::RuntimeConfigEdit SettingsDocument::Edit(std::string_view key,
                                                  std::string_view value,
                                                  bool empty_unsets) const {
  const std::string text = WithoutEmptyMapping(text_);
  if (key == kTouchKey) {
    return SetTouchInput(text, value);
  }
  if (key == kDeviceKey) {
    return SetDevicePreset(text, value);
  }
  if (key == kProxyKey) {
    return SetProxy(text, value);
  }
  if (key == kVrModeKey) {
    return SetVrMode(text, value);
  }
  if (key == kProxyUsernameKey) {
    return SetProxyLogin(text, value);
  }
  if (key == kProxyPasswordKey) {
    return runtime::SetRuntimeConfigString(text, key, value);
  }
  if (value.empty() && empty_unsets) {
    return runtime::UnsetRuntimeConfigValue(text, key);
  }
  if (IsDeviceDetail(key)) {
    return Then(ToDeviceBlock(text), [key, value](std::string_view block) {
      return runtime::SetRuntimeConfigString(block, key, value);
    });
  }
  return runtime::SetRuntimeConfigString(text, key, value);
}

bool SettingsDocument::Undo(std::string* error) {
  if (roblox_undo_.has_value()) {
    std::vector<runtime::RobloxGlobalSettingUpdate> updates =
        std::move(*roblox_undo_);
    roblox_undo_.reset();
    bool changed = false;
    std::string message;
    if (!runtime::WriteRobloxGlobalSettings(android_data_root_, updates,
                                            &changed, &message)) {
      if (error != nullptr) *error = message;
      return false;
    }
    std::string refresh_error;
    roblox_settings_ =
        runtime::ReadRobloxGlobalSettings(android_data_root_, &refresh_error);
    if (changed) ++saved_changes_;
    return true;
  }
  if (!undo_.has_value()) {
    return true;
  }
  const bool saved = Save({std::move(*undo_), {}}, error);
  undo_.reset();
  return saved;
}

bool SettingsDocument::Save(runtime::RuntimeConfigEdit edit,
                            std::string* error) {
  if (!edit) {
    *error = std::move(edit.error);
    return false;
  }
  std::string edited = std::move(edit.text);
  if (!HasYamlContent(edited)) {
    if (!edited.empty() && edited.back() != '\n') {
      edited += '\n';
    }
    edited += "{}\n";
  }
  if (edited == text_) {
    return true;
  }
  const runtime::RuntimeConfigSaveResult saved =
      runtime::SaveRuntimeConfigText(config_file_, text_, edited);
  if (!saved) {
    *error = saved.error;
    runtime::RuntimeConfigText read =
        runtime::ReadRuntimeConfigText(config_file_);
    if (read && read.text != text_) {
      Replace(std::move(read.text));
      undo_.reset();
    }
    return false;
  }
  undo_ = std::move(text_);
  roblox_undo_.reset();
  Replace(std::move(edited));
  ++saved_changes_;
  return true;
}

std::optional<TextPosition> JsonSyntaxFault(std::string_view text) {
  const JsonSyntaxProbe probe = ProbeJson(text);
  if (!probe.failed) {
    return std::nullopt;
  }
  return FaultPosition(probe, text);
}

std::string JsonSyntaxError(std::string_view text) {
  const std::optional<TextPosition> fault = JsonSyntaxFault(text);
  return fault.has_value() ? FaultMessage(*fault) : std::string();
}

FFlagsDocument::FFlagsDocument(std::filesystem::path file)
    : file_(std::move(file)) {}

runtime::RuntimeConfigText FFlagsDocument::Read() const {
  return runtime::ReadOptionalTextFile(file_);
}

bool FFlagsDocument::Load(std::string* error) {
  runtime::RuntimeConfigText read = Read();
  if (!read) {
    *error = read.error;
    return false;
  }
  if (!IsUtf8Text(read.text)) {
    *error = "fflags.json is not UTF-8 text. Fix or remove " + file_.string();
    return false;
  }
  disk_ = std::move(read.text);
  return true;
}

std::string FFlagsDocument::Text() const {
  if (disk_.find_first_not_of(" \t\r\n") == std::string::npos) {
    return "{\n}\n";
  }
  return disk_;
}

bool FFlagsDocument::Save(std::string_view text, std::string* error) {
  std::string content_error = FFlagsContentError(text);
  if (!content_error.empty()) {
    *error = std::move(content_error);
    return false;
  }
  const runtime::RuntimeConfigSaveResult saved = runtime::SaveCheckedTextFile(
      file_, disk_, text, [](const std::filesystem::path& candidate) {
        return services::LoadAndMergeFflagsFile(candidate, "{}").error;
      });
  if (!saved) {
    *error = saved.error;
    runtime::RuntimeConfigText read = Read();
    if (!read) {
      *error = read.error;
    } else if (read.text != disk_) {
      disk_ = std::move(read.text);
      *error =
          "fflags.json changed on disk since it was opened. Save again to "
          "replace it.";
    }
    return false;
  }
  disk_ = std::string(text);
  return true;
}

}
}
