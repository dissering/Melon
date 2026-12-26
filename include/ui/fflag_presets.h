#ifndef MELON_UI_FFLAG_PRESETS_H_
#define MELON_UI_FFLAG_PRESETS_H_

#include <cstddef>
#include <string>
#include <string_view>
#include <vector>

namespace melon {
namespace ui {


struct FlagEffect {
  std::string_view text;
  bool cost = false;
};

struct FlagLevel {
  std::string_view label;
  std::string_view description;
  std::vector<std::string_view> values;
};

struct CatalogFlag {
  std::vector<std::string_view> names;
  std::string_view group;
  std::string_view summary;
  std::string_view details;
  std::vector<FlagEffect> effects;
  std::vector<FlagLevel> levels;
  std::size_t default_level = 0;
  int minimum = 0;
  int maximum = 0;
  int step = 1;
  int default_number = 0;
};

struct FlagGroup {
  std::string_view name;
  std::string_view icon_name;
};

const std::vector<FlagGroup>& FlagGroups();
const std::vector<CatalogFlag>& FlagCatalog();
const CatalogFlag* FindCatalogFlag(std::string_view first_name);

bool IsRemovedFlag(std::string_view name);

struct PresetFlag {
  std::string name;
  std::string value;
  bool on = true;
};

struct Preset {
  std::string name;
  std::vector<PresetFlag> flags;
};

struct FFlagPresets {
  std::string active;
  std::vector<Preset> presets;

  Preset* Find(std::string_view name);
  const Preset* Find(std::string_view name) const;
};

bool ParseFFlags(std::string_view text, std::vector<PresetFlag>* flags,
                 std::string* error);

std::string FFlagsText(const Preset& preset);

bool HoldsFlags(const Preset& preset, const std::vector<PresetFlag>& flags);

bool LoadPresets(std::string_view text, const std::vector<PresetFlag>& fflags,
                 FFlagPresets* presets, std::string* error);

std::string PresetsText(const FFlagPresets& presets);

std::string UniquePresetName(const FFlagPresets& presets,
                             std::string_view base);

inline constexpr std::size_t kNoLevel = static_cast<std::size_t>(-1);

struct PresetRow {
  const CatalogFlag* flag = nullptr;
  std::vector<std::size_t> entries;
  bool on = true;
  std::size_t level = kNoLevel;
  bool removed = false;
};

std::vector<PresetRow> PresetRows(const Preset& preset);

int RowNumber(const Preset& preset, const PresetRow& row, int fallback);

bool HasCatalogFlag(const Preset& preset, const CatalogFlag& flag);

void AddCatalogFlag(Preset* preset, const CatalogFlag& flag);

void SetRowOn(Preset* preset, const PresetRow& row, bool on);
void SetRowLevel(Preset* preset, const PresetRow& row, std::size_t level);
void SetRowNumber(Preset* preset, const PresetRow& row, int number);
void RemoveRow(Preset* preset, const PresetRow& row);

std::vector<const CatalogFlag*> FindFlags(std::string_view group,
                                          std::string_view query);

}
}

#endif
