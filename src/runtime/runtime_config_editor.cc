// SPDX-License-Identifier: Apache-2.0

// Source-preserving YAML config editing (set/unset/get dotted keys
// with byte-level edits, commented-key handling, and verified
// re-parse) lives in the Rust runtime-config-editor crate
// (crates/runtime-config-editor); this file is the thin C++ wrapper
// behind the unchanged header API.
#include "runtime/runtime_config_editor.h"

#include <string>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_rce_set(const char* text, const char* key, const char* value);
char* melon_rce_unset(const char* text, const char* key);
char* melon_rce_get(const char* text, const char* key);
void melon_rce_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

std::string TakeRceString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_rce_free_string(text);
  return result;
}

nlohmann::json RceBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

RuntimeConfigEdit RceEdit(const std::string& contents) {
  const auto blob = RceBlob(contents);
  RuntimeConfigEdit edit;
  edit.text = blob.value("text", std::string());
  edit.error = blob.value("error", std::string());
  return edit;
}

}  // namespace

RuntimeConfigEdit SetRuntimeConfigString(std::string_view text,
                                         std::string_view key,
                                         std::string_view value) {
  return RceEdit(TakeRceString(melon_rce_set(
      std::string(text).c_str(), std::string(key).c_str(),
      std::string(value).c_str())));
}

RuntimeConfigEdit UnsetRuntimeConfigValue(std::string_view text,
                                          std::string_view key) {
  return RceEdit(TakeRceString(melon_rce_unset(std::string(text).c_str(),
                                               std::string(key).c_str())));
}

RuntimeConfigValue GetRuntimeConfigValue(std::string_view text,
                                         std::string_view key) {
  const auto blob = RceBlob(
      TakeRceString(melon_rce_get(std::string(text).c_str(),
                                  std::string(key).c_str())));
  RuntimeConfigValue result;
  result.found = blob.value("found", false);
  result.value = blob.value("value", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace runtime
}  // namespace melon
