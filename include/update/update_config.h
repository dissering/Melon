#ifndef MELON_UPDATE_UPDATE_CONFIG_H_
#define MELON_UPDATE_UPDATE_CONFIG_H_

#include <filesystem>
#include <string>
#include <vector>

namespace melon::update {

struct UpdateConfig {
  bool automatic = true;
  std::string source = "apk-pure";
  // auto, notify or off.
  std::string melon = "auto";
};

struct UpdateConfigResult {
  UpdateConfig config;
  bool file_loaded = false;
  std::vector<std::string> warnings;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

// Other top-level sections are handled by runtime_config_file.cc.
UpdateConfigResult LoadUpdateConfig(const std::filesystem::path& path);

}  // namespace melon::update

#endif  // MELON_UPDATE_UPDATE_CONFIG_H_
