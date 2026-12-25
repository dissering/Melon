// SPDX-License-Identifier: Apache-2.0

// Android binary XML manifest parsing lives in the Rust
// android-manifest crate (crates/android-manifest); this file is the
// thin C++ wrapper behind the unchanged header API.
#include "update/android_manifest.h"

#include <nlohmann/json.hpp>
#include <string>

extern "C" {
char* melon_am_parse(const unsigned char* data, size_t len);
void melon_am_free_string(char* text);
}

namespace melon::update {

AndroidManifestIdentity ParseAndroidManifest(std::string_view binary_xml) {
  AndroidManifestIdentity result;
  char* raw = melon_am_parse(
      reinterpret_cast<const unsigned char*>(binary_xml.data()),
      binary_xml.size());
  if (raw == nullptr) {
    result.error = "AndroidManifest.xml is not valid binary XML";
    return result;
  }
  const std::string contents = raw;
  melon_am_free_string(raw);
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "AndroidManifest.xml is not valid binary XML";
    return result;
  }
  result.package_name = blob.value("package_name", std::string());
  result.version_name = blob.value("version_name", std::string());
  result.split_name = blob.value("split_name", std::string());
  result.version_code = blob.value("version_code", std::uint64_t{0});
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
