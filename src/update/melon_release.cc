// SPDX-License-Identifier: Apache-2.0

// Release parsing (latest-release document, version comparison, asset
// naming, SHA256SUMS) and Ed25519 verification live in the Rust
// melon-release crate (crates/melon-release); this file is the thin C++
// wrapper behind the unchanged header API. Documents cross the FFI as
// JSON text; the signature check stays binary-safe.
#include "update/melon_release.h"

#include <nlohmann/json.hpp>
#include <string>

extern "C" {
char* melon_rel_parse_latest(const char* body);
int melon_rel_compare(const char* a, const char* b, int* out);
char* melon_rel_asset_name(int kind, const char* distro_version,
                           const char* version);
char* melon_rel_parse_sums(const char* text);
int melon_rel_verify(const unsigned char* message, size_t message_len,
                     const unsigned char* signature, size_t signature_len,
                     const char* public_key_pem, char** err_out);
void melon_rel_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_rel_free_string(text);
  return result;
}

bool Fail(std::string* error, const std::string& message) {
  if (error != nullptr) *error = message;
  return false;
}

std::string JsonError(const nlohmann::json& json) {
  return json.is_object() ? json.value("error", std::string()) : std::string();
}

}  // namespace

const ReleaseAsset* MelonRelease::Find(std::string_view name) const {
  for (const ReleaseAsset& asset : assets) {
    if (asset.name == name) return &asset;
  }
  return nullptr;
}

std::optional<MelonRelease> ParseLatestRelease(std::string_view body,
                                               std::string* error) {
  const std::string text(body);
  const std::string contents = TakeString(melon_rel_parse_latest(text.c_str()));
  const auto json = nlohmann::json::parse(contents, nullptr, false);
  if (json.is_discarded() || !json.is_object() || !json.value("ok", false)) {
    Fail(error, JsonError(json).empty() ? "GitHub returned no usable release"
                                        : JsonError(json));
    return std::nullopt;
  }
  MelonRelease release;
  release.version = json.value("version", std::string());
  release.page = json.value("page", std::string());
  if (json.contains("assets") && json["assets"].is_array()) {
    for (const auto& item : json["assets"]) {
      ReleaseAsset asset;
      asset.name = item.value("name", std::string());
      asset.url = item.value("url", std::string());
      asset.size = item.value("size", std::uint64_t{0});
      release.assets.push_back(std::move(asset));
    }
  }
  return release;
}

std::optional<int> CompareVersions(std::string_view a, std::string_view b) {
  const std::string left(a);
  const std::string right(b);
  int compared = 0;
  if (melon_rel_compare(left.c_str(), right.c_str(), &compared) == 0) {
    return std::nullopt;
  }
  return compared;
}

std::optional<std::string> AssetNameFor(const InstallMethod& method,
                                        std::string_view version) {
  const std::string distro = method.distro_version;
  const std::string text(version);
  char* name = melon_rel_asset_name(static_cast<int>(method.kind),
                                    distro.c_str(), text.c_str());
  if (name == nullptr) return std::nullopt;
  return TakeString(name);
}

std::optional<std::map<std::string, std::string>> ParseSums(
    std::string_view text, std::string* error) {
  const std::string body(text);
  const std::string contents = TakeString(melon_rel_parse_sums(body.c_str()));
  const auto json = nlohmann::json::parse(contents, nullptr, false);
  if (json.is_discarded() || !json.is_object() || !json.value("ok", false)) {
    Fail(error, JsonError(json).empty() ? "SHA256SUMS has a malformed line"
                                        : JsonError(json));
    return std::nullopt;
  }
  std::map<std::string, std::string> sums;
  if (json.contains("sums") && json["sums"].is_object()) {
    for (const auto& [name, hash] : json["sums"].items()) {
      if (hash.is_string()) {
        sums[name] = hash.get<std::string>();
      }
    }
  }
  return sums;
}

bool VerifyEd25519(std::string_view message, std::string_view signature,
                   std::string_view public_key_pem, std::string* error) {
  const std::string pem(public_key_pem);
  char* error_message = nullptr;
  const int ok = melon_rel_verify(
      reinterpret_cast<const unsigned char*>(message.data()), message.size(),
      reinterpret_cast<const unsigned char*>(signature.data()),
      signature.size(), pem.c_str(), &error_message);
  if (ok != 0) return true;
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_rel_free_string(error_message);
  } else if (error != nullptr) {
    *error = "the release signature does not match";
  }
  return false;
}

}  // namespace melon::update
