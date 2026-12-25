// SPDX-License-Identifier: Apache-2.0

// HostAbi profile derivation (ELF inspection, APS2 relocation
// decoding, Capstone signature matching, sidecar/manifest emission)
// lives in the Rust host-abi-deriver crate (crates/host-abi-deriver);
// this file is the thin C++ wrapper behind the unchanged header API.
#include "update/host_abi_deriver.h"

#include <cstdint>
#include <string>

#include <nlohmann/json.hpp>

#include "compat/guest_abi.h"

extern "C" {
char* melon_had_derive(const char* input_json);
char* melon_had_read_identity(const char* input_json);
void melon_had_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeHadString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_had_free_string(text);
  return result;
}

nlohmann::json HadBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

}  // namespace

HostAbiSidecarIdentity ReadHostAbiSidecarIdentity(
    const std::filesystem::path& sidecar) {
  HostAbiSidecarIdentity result;
  const nlohmann::json input = {{"sidecar", sidecar.string()}};
  const auto blob =
      HadBlob(TakeHadString(melon_had_read_identity(input.dump().c_str())));
  result.elf_build_id = blob.value("elf_build_id", std::string());
  result.payload_id = blob.value("payload_id", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

HostAbiDerivationResult DeriveHostAbiProfile(
    const HostAbiDerivationOptions& options) {
  HostAbiDerivationResult result;
  nlohmann::json manifests = nlohmann::json::array();
  for (const auto& manifest : options.reference_compatibility_manifests) {
    manifests.push_back(manifest.string());
  }
  const nlohmann::json input = {
      {"reference_library", options.reference_library.string()},
      {"reference_profile", options.reference_profile.string()},
      {"reference_compatibility_manifests", std::move(manifests)},
      {"runtime_fallback_library",
       options.runtime_fallback_library.string()},
      {"candidate_payload_directory",
       options.candidate_payload_directory.string()},
      {"output_directory", options.output_directory.string()},
      {"guest_machine", compat::kGuestElfMachine},
      {"guest_abi", std::string(compat::kGuestAbi)},
  };
  const auto blob =
      HadBlob(TakeHadString(melon_had_derive(input.dump().c_str())));
  result.profile = blob.value("profile", std::string());
  result.compatibility_manifest =
      blob.value("compatibility_manifest", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
