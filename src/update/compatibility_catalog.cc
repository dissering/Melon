// SPDX-License-Identifier: Apache-2.0

// Compatibility-catalog reading (bounded manifest IO, schema check,
// supported-profile selection, host-ABI references/sidecars) lives in
// the Rust update-state crate (crates/update-state); this file is the
// thin C++ wrapper behind the unchanged header API. Documents cross
// the FFI as JSON text.
#include "update/compatibility_catalog.h"

#include <nlohmann/json.hpp>
#include <string>

#include "compat/guest_abi.h"

extern "C" {
char* melon_cat_read_document(const char* path);
char* melon_cat_load(const char* path, const char* guest_abi);
char* melon_cat_preferred(const char* profiles_json);
char* melon_cat_find(const char* profiles_json, const char* version_name,
                     uint64_t version_code);
char* melon_cat_references(const char* path, const char* guest_abi);
void melon_state_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_state_free_string(text);
  return result;
}

nlohmann::json ParseBlob(const std::string& contents) {
  return nlohmann::json::parse(contents, nullptr, false);
}

std::string ProfilesJson(const std::vector<SupportedPayloadProfile>& profiles) {
  nlohmann::json array = nlohmann::json::array();
  for (const auto& profile : profiles) {
    array.push_back({{"version_name", profile.version_name},
                     {"version_code", profile.version_code},
                     {"elf_build_id", profile.elf_build_id}});
  }
  return array.dump();
}

std::optional<SupportedPayloadProfile> ProfileFromJson(
    const nlohmann::json& json) {
  if (!json.is_object()) return std::nullopt;
  SupportedPayloadProfile profile;
  profile.version_name = json.value("version_name", std::string());
  profile.version_code = json.value("version_code", std::uint64_t{0});
  profile.elf_build_id = json.value("elf_build_id", std::string());
  return profile;
}

}  // namespace

nlohmann::json ReadCompatibilityCatalog(const std::filesystem::path& path,
                                        std::string* error) {
  const std::string contents =
      TakeString(melon_cat_read_document(path.c_str()));
  const auto blob = ParseBlob(contents);
  if (blob.is_discarded() || !blob.is_object() || !blob.value("ok", false)) {
    if (error != nullptr) {
      *error = blob.is_object() ? blob.value("error", std::string())
                                : "compatibility manifest has an unsupported schema";
    }
    return nullptr;
  }
  return blob.value("document", nlohmann::json(nullptr));
}

CompatibilityCatalogResult LoadCompatibilityCatalog(
    const std::filesystem::path& path) {
  CompatibilityCatalogResult result;
  const std::string abi(compat::kGuestAbi);
  const std::string contents =
      TakeString(melon_cat_load(path.c_str(), abi.c_str()));
  const auto blob = ParseBlob(contents);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "compatibility manifest has an unsupported schema";
    return result;
  }
  result.error = blob.value("error", std::string());
  if (blob.contains("profiles") && blob["profiles"].is_array()) {
    for (const auto& item : blob["profiles"]) {
      if (auto profile = ProfileFromJson(item)) {
        result.profiles.push_back(std::move(*profile));
      }
    }
  }
  return result;
}

std::optional<SupportedPayloadProfile> PreferredSupportedProfile(
    const std::vector<SupportedPayloadProfile>& profiles) {
  const std::string text = ProfilesJson(profiles);
  char* raw = melon_cat_preferred(text.c_str());
  if (raw == nullptr) return std::nullopt;
  const auto blob = ParseBlob(TakeString(raw));
  return ProfileFromJson(blob);
}

std::optional<SupportedPayloadProfile> FindSupportedProfile(
    const std::vector<SupportedPayloadProfile>& profiles,
    std::string_view version_name, std::uint64_t version_code) {
  const std::string text = ProfilesJson(profiles);
  const std::string name(version_name);
  char* raw = melon_cat_find(text.c_str(), name.c_str(), version_code);
  if (raw == nullptr) return std::nullopt;
  const auto blob = ParseBlob(TakeString(raw));
  return ProfileFromJson(blob);
}

std::vector<CatalogReference> LoadCatalogReferences(
    const std::filesystem::path& catalog, std::string* error) {
  std::vector<CatalogReference> references;
  error->clear();
  const std::string abi(compat::kGuestAbi);
  const std::string contents =
      TakeString(melon_cat_references(catalog.c_str(), abi.c_str()));
  const auto blob = ParseBlob(contents);
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "compatibility manifest has an unsupported schema";
    return references;
  }
  *error = blob.value("error", std::string());
  if (blob.contains("references") && blob["references"].is_array()) {
    for (const auto& item : blob["references"]) {
      CatalogReference reference;
      if (auto profile = ProfileFromJson(item)) {
        reference.profile = std::move(*profile);
      }
      reference.payload_id = item.value("payload_id", std::string());
      reference.sidecar = item.value("sidecar", std::string());
      references.push_back(std::move(reference));
    }
  }
  return references;
}

}  // namespace melon::update
