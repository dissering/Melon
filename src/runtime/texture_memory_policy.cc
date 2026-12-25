// SPDX-License-Identifier: Apache-2.0

// Host-memory detection, texture budget sizing, and the video-memory
// override merge live in the Rust client-settings-policies crate
// (crates/client-settings-policies); this file is the thin C++ wrapper
// behind the unchanged header API.
#include "runtime/texture_memory_policy.h"

#include <cstdint>
#include <string>

extern "C" {
uint64_t melon_cs_detect_host_memory();
uint64_t melon_cs_texture_budget(uint64_t host_bytes);
int melon_cs_merge_texture(uint64_t budget_bytes, const char* base_json,
                           char** out_json, char** err_out);
void melon_cs_free_string(char* text);
}

namespace melon {
namespace runtime {

uint64_t DetectHostMemoryBytes() { return melon_cs_detect_host_memory(); }

uint64_t CalculateTextureMemoryBudgetBytes(uint64_t host_memory_bytes) {
  return melon_cs_texture_budget(host_memory_bytes);
}

bool MergeTextureMemoryClientSettingsOverrides(uint64_t budget_bytes,
                                               std::string_view base_json,
                                               std::string* merged_json,
                                               std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "texture memory client-settings output is required";
    }
    return false;
  }
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  if (melon_cs_merge_texture(budget_bytes, base.c_str(), &out,
                             &error_message) == 0) {
    melon_cs_free_string(out);
    if (error_message != nullptr) {
      if (error != nullptr) *error = error_message;
      melon_cs_free_string(error_message);
    }
    return false;
  }
  *merged_json = out != nullptr ? out : "";
  melon_cs_free_string(out);
  return true;
}

}  // namespace runtime
}  // namespace melon
