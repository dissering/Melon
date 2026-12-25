// SPDX-License-Identifier: Apache-2.0

// APK Signature Scheme v2/v3 verification (signing-block parsing,
// signer signature and chunked content-digest verification, signer
// certificate fingerprints) lives in the Rust apk-signature crate
// (crates/apk-signature); this file is the thin C++ wrapper behind the
// unchanged header API.
#include "update/apk_signature.h"

#include <string>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_aps_verify(const char* path);
void melon_aps_free_string(char* text);
}

namespace melon::update {

ApkSignatureResult VerifyApkSignature(const std::filesystem::path& apk_path) {
  ApkSignatureResult result;
  char* raw = melon_aps_verify(apk_path.string().c_str());
  std::string contents = raw != nullptr ? raw : "";
  melon_aps_free_string(raw);
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "cannot open APK for signature verification";
    return result;
  }
  if (blob.contains("certificates") && blob["certificates"].is_array()) {
    for (const auto& cert : blob["certificates"]) {
      if (cert.is_string()) result.certificate_sha256.push_back(cert.get<std::string>());
    }
  }
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
