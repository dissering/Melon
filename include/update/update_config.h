#ifndef MELON_UPDATE_UPDATE_CONFIG_H_
#define MELON_UPDATE_UPDATE_CONFIG_H_

#include <filesystem>
#include <string>
#include <vector>

namespace melon::update {

struct UpdateConfig {
  bool automatic = true;
  std::string source = "github";
  std::string melon = "auto";
};

struct UpdateConfigResult {
  UpdateConfig config;
  bool file_loaded = false;
  std::vector<std::string> warnings;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

UpdateConfigResult LoadUpdateConfig(const std::filesystem::path& path);

}

#endif
