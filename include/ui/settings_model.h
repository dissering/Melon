#ifndef MELON_UI_SETTINGS_MODEL_H_
#define MELON_UI_SETTINGS_MODEL_H_

#include <cstddef>
#include <filesystem>
#include <functional>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "runtime/roblox_global_settings.h"
#include "runtime/runtime_config_editor.h"
#include "runtime/runtime_config_store.h"

namespace melon {
namespace ui {


enum class SettingKind {
  kChoice,
  kToggle,
  kFrameRate,
  kNumber,
  kText,
  kPassword,
  kFile,
  kDevice,
  kEditor,
  kFolder,
  kCache,
  kMelonRelease,
  kFont,
  kCursor,
  kSound,
  kLinkHandler,
  kSlider,
};

struct SettingChoice {
  std::string_view value;
  std::string_view label;
};

struct Setting {
  std::string_view key;
  std::string_view title;
  std::string_view subtitle;
  SettingKind kind = SettingKind::kChoice;
  std::vector<SettingChoice> choices;
  std::string_view default_value;
  std::vector<std::pair<std::string_view, std::string_view>> aliases;
  double minimum = 0;
  double maximum = 1048576;
  double step = 256;
  std::string_view zero_label = {};
  bool live = false;
  bool applies_here = false;
  std::string_view confirm_off_title = {};
  std::string_view confirm_off_body = {};
  std::string_view roblox_type = {};
};

bool IsRobloxSettingKey(std::string_view key);

struct SettingsGroup {
  std::string_view title;
  std::vector<Setting> settings;
  std::string_view expander = {};
  std::string_view expander_subtitle = {};
  bool expander_switch = false;
  std::string_view description = {};
  std::size_t more_from = 0;
};

struct SettingsPage {
  std::string_view name;
  std::string_view title;
  std::string_view icon_name;
  std::string_view section;
  std::vector<SettingsGroup> groups;
};

const std::vector<SettingsPage>& SettingsPages();

inline constexpr std::size_t kNoChoice = static_cast<std::size_t>(-1);

std::size_t ChoiceIndex(const Setting& setting, std::string_view value);

struct DeviceChoice {
  std::string value;
  std::string label;
};

std::vector<DeviceChoice> DeviceChoices(const Setting& setting,
                                        const std::vector<std::string>& devices,
                                        std::string_view value);

bool ToggleState(const Setting& setting, std::string_view value);

enum class FrameRateMode {
  kRoblox,
  kDisplay,
  kUnlimited,
  kCustom,
};

struct FrameRate {
  FrameRateMode mode = FrameRateMode::kRoblox;
  int custom = 0;
};

inline constexpr int kDefaultCustomFrameRate = 120;
inline constexpr int kMaximumCustomFrameRate = 9999;

std::string NumberValue(double number, double step = 1);

FrameRate ParseFrameRate(std::string_view value);
std::string FrameRateValue(const FrameRate& rate);

FrameRate FrameRateSettingState(const Setting& setting, std::string_view value);
std::string FrameRateSettingValue(const Setting& setting,
                                  const FrameRate& rate);

class SettingsDocument {
 public:
  explicit SettingsDocument(std::filesystem::path config_file,
                             std::filesystem::path android_data_root = {});

  bool Load(std::string* error);

  const std::string& roblox_error() const { return roblox_error_; }

  std::string Value(std::string_view key) const;

  bool IsSet(std::string_view key) const;

  bool Set(std::string_view key, std::string_view value, std::string* error);

  bool SetText(std::string_view key, std::string_view value,
               std::string* error);

  bool IsActive(std::string_view key) const;

  std::string DefaultChoiceLabel(const Setting& setting) const;

  bool IsChanged(const Setting& setting) const;

  bool Reset(const Setting& setting, std::string* error);

  bool CanUndo() const {
    return undo_.has_value() || roblox_undo_.has_value();
  }

  bool Undo(std::string* error);

  void ForgetUndo() {
    undo_.reset();
    roblox_undo_.reset();
  }

  std::size_t saved_changes() const { return saved_changes_; }

  const std::filesystem::path& config_file() const { return config_file_; }

 private:
  runtime::RuntimeConfigEdit Edit(std::string_view key, std::string_view value,
                                  bool empty_unsets) const;
  bool Save(runtime::RuntimeConfigEdit edit, std::string* error);
  bool SaveRoblox(std::string_view key, std::string_view value,
                   std::string* error);
  std::string DefaultValue(const Setting& setting) const;
  bool IsSwitchedOn(std::string_view key) const;

  void Replace(std::string text);

  std::filesystem::path config_file_;
  std::filesystem::path android_data_root_;
  std::string text_;
  mutable std::map<std::string, runtime::RuntimeConfigValue, std::less<>>
      values_;
  runtime::RobloxGlobalSettings roblox_settings_;
  std::string roblox_error_;
  std::optional<std::vector<runtime::RobloxGlobalSettingUpdate>> roblox_undo_;
  std::optional<std::string> undo_;
  std::size_t saved_changes_ = 0;
};

struct TextPosition {
  std::size_t line = 1;
  std::size_t column = 1;
};

std::optional<TextPosition> JsonSyntaxFault(std::string_view text);

std::string JsonSyntaxError(std::string_view text);

std::string FFlagsContentError(std::string_view text);

class FFlagsDocument {
 public:
  explicit FFlagsDocument(std::filesystem::path file);

  bool Load(std::string* error);

  std::string Text() const;

  bool Save(std::string_view text, std::string* error);

  const std::filesystem::path& file() const { return file_; }

 private:
  runtime::RuntimeConfigText Read() const;

  std::filesystem::path file_;
  std::string disk_;
};

}
}

#endif
