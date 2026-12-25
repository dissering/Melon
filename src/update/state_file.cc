// SPDX-License-Identifier: Apache-2.0

// Guarded state-file IO lives in the Rust update-state crate
// (crates/update-state); this file is the thin C++ wrapper behind the
// unchanged header API. Documents cross the FFI as JSON text.
#include "update/state_file.h"

#include <string>

extern "C" {
char* melon_state_read(const char* path);
int melon_state_write(const char* path, const char* document_json);
void melon_state_free_string(char* text);
}

namespace melon::update {

nlohmann::json ReadStateFile(const std::filesystem::path& path) {
  char* text = melon_state_read(path.c_str());
  if (text == nullptr) {
    return nullptr;
  }
  const std::string contents = text;
  melon_state_free_string(text);
  auto document = nlohmann::json::parse(contents, nullptr, false);
  return document.is_object() ? document : nlohmann::json(nullptr);
}

bool WriteStateFile(const std::filesystem::path& path,
                    const nlohmann::json& document) {
  const std::string contents = document.dump();
  return melon_state_write(path.c_str(), contents.c_str()) != 0;
}

}  // namespace melon::update
