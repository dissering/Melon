// SPDX-License-Identifier: Apache-2.0

// The offer state machine and catalog-path resolution live in the Rust
// update-state crate (crates/update-state); this file is the thin C++
// wrapper behind the unchanged header API. Compatibility-catalog loading
// (pinned profile selection and archive sizes) stays here for now and
// its results cross the FFI as plain values.
#include "update/roblox_update_offer.h"

#include <nlohmann/json.hpp>
#include <optional>
#include <string>

#include "compat/guest_abi.h"
#include "update/compatibility_catalog.h"

extern "C" {
char* melon_offer_catalog_path(const char* executable, const char* fallback);
char* melon_offer_read(const char* data_root, const char* runtime_build_id,
                       const char* checked_name, uint64_t checked_code,
                       int has_pinned, const char* pinned_name,
                       uint64_t pinned_code, uint64_t pinned_archive_bytes);
void melon_state_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_state_free_string(text);
  return result;
}

const nlohmann::json& Field(const nlohmann::json& object, const char* key) {
  static const nlohmann::json kNull;
  if (!object.is_object()) return kNull;
  const auto found = object.find(key);
  return found == object.end() ? kNull : *found;
}

struct Version {
  std::string name;
  std::uint64_t code = 0;
};

Version ReadVersion(const nlohmann::json& object) {
  const nlohmann::json& name = Field(object, "version_name");
  const nlohmann::json& code = Field(object, "version_code");
  if (!name.is_string() || !code.is_number_unsigned()) return {};
  return {name.get<std::string>(), code.get<std::uint64_t>()};
}

// Total archive bytes of the catalog entry for `version_code` on this
// guest ABI (0 when the catalog or entry is unusable).
std::uint64_t ArchiveBytes(const std::filesystem::path& catalog,
                           std::uint64_t version_code) {
  std::string error;
  const nlohmann::json document = ReadCompatibilityCatalog(catalog, &error);
  if (document.is_null()) return 0;
  for (const nlohmann::json& entry : document["profiles"]) {
    const nlohmann::json& abi = Field(entry, "abi");
    const bool guest_abi = abi.is_null()
                               ? std::string_view("x86_64") == compat::kGuestAbi
                               : abi.is_string() &&
                                     abi.get_ref<const std::string&>() ==
                                         compat::kGuestAbi;
    if (ReadVersion(entry).code != version_code || !guest_abi) continue;
    const nlohmann::json& archives = Field(entry, "archives");
    if (!archives.is_array()) return 0;
    std::uint64_t total = 0;
    for (const nlohmann::json& archive : archives) {
      const nlohmann::json& size = Field(archive, "size");
      if (!size.is_number_unsigned()) return 0;
      total += size.get<std::uint64_t>();
    }
    return total;
  }
  return 0;
}

}  // namespace

std::filesystem::path RobloxCatalogPath(const std::filesystem::path& executable,
                                        const std::filesystem::path& fallback) {
  char* text = melon_offer_catalog_path(executable.c_str(), fallback.c_str());
  if (text == nullptr) return fallback;
  return std::filesystem::path(TakeString(text));
}

RobloxUpdateOffer ReadRobloxUpdateOffer(const std::filesystem::path& data_root,
                                        const std::filesystem::path& catalog,
                                        std::string_view runtime_build_id,
                                        std::string_view checked_name,
                                        std::uint64_t checked_code) {
  const CompatibilityCatalogResult supported = LoadCompatibilityCatalog(catalog);
  const std::optional<SupportedPayloadProfile> pinned =
      supported ? PreferredSupportedProfile(supported.profiles) : std::nullopt;
  const std::uint64_t archive_bytes =
      pinned ? ArchiveBytes(catalog, pinned->version_code) : 0;
  const std::string runtime(runtime_build_id);
  const std::string checked(checked_name);
  const std::string pinned_name = pinned ? pinned->version_name : "";
  char* text = melon_offer_read(
      data_root.c_str(), runtime.c_str(), checked.c_str(), checked_code,
      pinned ? 1 : 0, pinned_name.c_str(), pinned ? pinned->version_code : 0,
      archive_bytes);
  RobloxUpdateOffer offer;
  if (text == nullptr) return offer;
  const std::string contents = TakeString(text);
  const auto json = nlohmann::json::parse(contents, nullptr, false);
  if (json.is_discarded() || !json.is_object()) return offer;
  offer.installed_name = json.value("installed_name", std::string());
  offer.installed_code = json.value("installed_code", std::uint64_t{0});
  offer.newer_name = json.value("newer_name", std::string());
  offer.newer_code = json.value("newer_code", std::uint64_t{0});
  offer.download_bytes = json.value("download_bytes", std::uint64_t{0});
  return offer;
}

}  // namespace melon::update
