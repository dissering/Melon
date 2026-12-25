// SPDX-License-Identifier: Apache-2.0

// The one-shot unsafe-latest launch (validation, environment build,
// spawn, exit reporting) lives in the Rust unsafe-latest-runner crate
// (crates/unsafe-latest-runner); this file is the thin C++ wrapper
// behind the unchanged header API.
#include "update/unsafe_latest_runner.h"

#include <nlohmann/json.hpp>
#include <string>

extern "C" {
char* melon_ul_run(const char* input_json);
void melon_ul_free_string(char* text);
}

namespace melon::update {

UnsafeLatestRunResult RunUnsafeLatestCandidate(
    const UnsafeLatestRunOptions& options) {
  nlohmann::json inherited = nlohmann::json::array();
  for (const std::string& entry : options.inherited_environment) {
    inherited.push_back(entry);
  }
  const nlohmann::json input = {
      {"runtime_binary", options.runtime_binary.string()},
      {"payload_directory", options.payload_directory.string()},
      {"compatibility_manifest", options.compatibility_manifest.string()},
      {"host_abi_profile", options.host_abi_profile.string()},
      {"inherited_environment", std::move(inherited)},
  };
  char* raw = melon_ul_run(input.dump().c_str());
  UnsafeLatestRunResult result;
  if (raw == nullptr) {
    result.error = "unsafe latest runtime is not an executable regular file";
    return result;
  }
  const std::string contents = raw;
  melon_ul_free_string(raw);
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "unsafe latest runtime is not an executable regular file";
    return result;
  }
  result.exit_code = blob.value("exit_code", -1);
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
