// SPDX-License-Identifier: Apache-2.0

// Update-configuration loading lives in the Rust update-state crate
// (crates/update-state); this file is the thin C++ wrapper behind the
// unchanged header API. The Rust side returns one JSON result document.
#include "update/update_config.h"

#include <nlohmann/json.hpp>
#include <string>

extern "C" {
char* melon_uc_load(const char* path);
void melon_state_free_string(char* text);
}

namespace melon::update {

UpdateConfigResult LoadUpdateConfig(const std::filesystem::path& path) {
  UpdateConfigResult result;
  char* text = melon_uc_load(path.c_str());
  if (text == nullptr) {
    result.error = "cannot parse update configuration";
    return result;
  }
  const std::string contents = text;
  melon_state_free_string(text);
  const auto document = nlohmann::json::parse(contents, nullptr, false);
  if (document.is_discarded() || !document.is_object()) {
    result.error = "cannot parse update configuration";
    return result;
  }
  result.config.automatic = document.value("automatic", true);
  result.config.source = document.value("source", std::string("github"));
  result.config.melon = document.value("melon", std::string("auto"));
  result.file_loaded = document.value("file_loaded", false);
  result.error = document.value("error", std::string());
  if (document.contains("warnings") && document["warnings"].is_array()) {
    for (const auto& warning : document["warnings"]) {
      if (warning.is_string()) {
        result.warnings.push_back(warning.get<std::string>());
      }
    }
  }
  return result;
}

}  // namespace melon::update
