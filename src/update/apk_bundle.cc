// SPDX-License-Identifier: Apache-2.0

// APK bundle preparation (candidate collection/inspection, signing
// trust matching, ELF validation, payload assembly) lives in the Rust
// apk-bundle crate (crates/apk-bundle); this file is the thin C++
// wrapper behind the unchanged header API. Zip listing/extraction,
// manifest parsing, signature verification, and payload inspection are
// forwarded through trampolines to the existing C++ implementations.
#include "update/apk_bundle.h"

#include <cstdlib>
#include <cstring>
#include <string>

#include <nlohmann/json.hpp>

#include "compat/guest_abi.h"
#include "update/android_manifest.h"
#include "update/apk_signature.h"
#include "update/payload_integrity.h"
#include "update/zip_archive.h"

extern "C" {
char* melon_ab_prepare(const char* input_json, size_t list_addr,
                       void* list_ctx, size_t read_addr, void* read_ctx,
                       size_t extract_addr, void* extract_ctx,
                       size_t prefix_addr, void* prefix_ctx,
                       size_t manifest_addr, void* manifest_ctx,
                       size_t verifysig_addr, void* verifysig_ctx,
                       size_t inspect_addr, void* inspect_ctx);
void melon_ab_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeAbString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_ab_free_string(text);
  return result;
}

template <typename Function>
size_t AbAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

nlohmann::json IntegrityJson(const PayloadIntegrityResult& payload) {
  return {{"error", payload.error},
          {"payload_id", payload.payload_id},
          {"package_name", payload.metadata.package_name},
          {"version_name", payload.metadata.version_name},
          {"version_code", payload.metadata.version_code},
          {"build_id", payload.metadata.build_id},
          {"library_sha256", payload.metadata.library_sha256},
          {"base_apk_sha256", payload.metadata.base_apk_sha256},
          {"split_apk_sha256", payload.metadata.split_apk_sha256},
          {"webrtc_library_sha256", payload.metadata.webrtc_library_sha256},
          {"asset_tree_sha256", payload.metadata.asset_tree_sha256},
          {"asset_file_count", payload.metadata.asset_file_count}};
}

extern "C" char* AbListTrampoline(const char* path, void* /*ctx*/) {
  const ZipListResult listed =
      ListZipEntries(path != nullptr ? path : std::filesystem::path());
  nlohmann::json entries = nlohmann::json::array();
  for (const auto& entry : listed.entries) {
    entries.push_back({{"name", entry.name},
                       {"uncompressed_size", entry.uncompressed_size},
                       {"directory", entry.directory},
                       {"symbolic_link", entry.symbolic_link}});
  }
  const nlohmann::json doc = {{"error", listed.error},
                              {"entries", std::move(entries)}};
  return strdup(doc.dump().c_str());
}

extern "C" int AbReadTrampoline(const char* archive, const char* entry,
                                uint64_t maximum, unsigned char** out_ptr,
                                size_t* out_len, void* /*ctx*/) {
  const ZipReadResult read = ReadZipEntry(
      archive != nullptr ? archive : std::filesystem::path(),
      entry != nullptr ? entry : "", static_cast<std::size_t>(maximum));
  if (!read) return 0;
  unsigned char* buffer =
      static_cast<unsigned char*>(std::malloc(read.bytes.size()));
  if (buffer == nullptr && !read.bytes.empty()) return 0;
  if (!read.bytes.empty()) {
    std::memcpy(buffer, read.bytes.data(), read.bytes.size());
  }
  *out_ptr = buffer;
  *out_len = read.bytes.size();
  return 1;
}

extern "C" char* AbExtractTrampoline(const char* archive, const char* entry,
                                     const char* destination,
                                     uint64_t maximum, void* /*ctx*/) {
  std::string error;
  const bool ok = ExtractZipEntry(
      archive != nullptr ? archive : std::filesystem::path(),
      entry != nullptr ? entry : "",
      destination != nullptr ? destination : std::filesystem::path(),
      static_cast<std::size_t>(maximum), &error);
  return strdup(ok ? "" : error.c_str());
}

extern "C" char* AbExtractPrefixTrampoline(const char* archive,
                                           const char* prefix,
                                           const char* destination,
                                           uint64_t maximum_total,
                                           size_t* files_out, void* /*ctx*/) {
  std::string error;
  size_t files = 0;
  const bool ok = ExtractZipPrefix(
      archive != nullptr ? archive : std::filesystem::path(),
      prefix != nullptr ? prefix : "",
      destination != nullptr ? destination : std::filesystem::path(),
      static_cast<std::size_t>(maximum_total), &files, &error);
  if (ok && files_out != nullptr) *files_out = files;
  return strdup(ok ? "" : error.c_str());
}

extern "C" char* AbManifestTrampoline(const unsigned char* data, size_t len,
                                      void* /*ctx*/) {
  const AndroidManifestIdentity identity = ParseAndroidManifest(
      data != nullptr
          ? std::string_view(reinterpret_cast<const char*>(data), len)
          : std::string_view());
  const nlohmann::json doc = {{"error", identity.error},
                              {"package_name", identity.package_name},
                              {"version_name", identity.version_name},
                              {"split_name", identity.split_name},
                              {"version_code", identity.version_code}};
  return strdup(doc.dump().c_str());
}

extern "C" char* AbVerifySigTrampoline(const char* path, void* /*ctx*/) {
  const ApkSignatureResult signature =
      VerifyApkSignature(path != nullptr ? path : std::filesystem::path());
  nlohmann::json certs = nlohmann::json::array();
  for (const auto& cert : signature.certificate_sha256) {
    certs.push_back(cert);
  }
  const nlohmann::json doc = {{"error", signature.error},
                              {"certificates", std::move(certs)}};
  return strdup(doc.dump().c_str());
}

extern "C" char* AbInspectTrampoline(const char* dir, void* /*ctx*/) {
  const auto payload =
      InspectPreparedPayload(dir != nullptr ? dir : std::filesystem::path());
  return strdup(IntegrityJson(payload).dump().c_str());
}

}  // namespace

PreparedPayload PreparePayloadFromArchives(
    const std::vector<std::filesystem::path>& archives,
    const ExpectedPayloadIdentity& expected,
    const std::filesystem::path& signing_trust_manifest,
    const std::filesystem::path& workspace, std::string_view source) {
  PreparedPayload result;
  nlohmann::json archives_json = nlohmann::json::array();
  for (const auto& archive : archives) {
    archives_json.push_back(archive.string());
  }
  const nlohmann::json input = {
      {"archives", std::move(archives_json)},
      {"expected",
       {{"version_name", expected.version_name},
        {"version_code", expected.version_code},
        {"exact_build_id", expected.exact_build_id.has_value()
                               ? nlohmann::json(*expected.exact_build_id)
                               : nullptr}}},
      {"signing_trust_manifest", signing_trust_manifest.string()},
      {"workspace", workspace.string()},
      {"source", std::string(source)},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_name", std::string(compat::kGuestApkSplitName)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)},
      {"guest_split_hash_key", std::string(compat::kGuestSplitApkHashKey)},
      {"guest_lib_prefix", std::string(compat::kGuestLibApkEntryPrefix)},
      {"guest_machine", compat::kGuestElfMachine},
  };
  const std::string contents = TakeAbString(melon_ab_prepare(
      input.dump().c_str(), AbAddressOf(&AbListTrampoline), nullptr,
      AbAddressOf(&AbReadTrampoline), nullptr,
      AbAddressOf(&AbExtractTrampoline), nullptr,
      AbAddressOf(&AbExtractPrefixTrampoline), nullptr,
      AbAddressOf(&AbManifestTrampoline), nullptr,
      AbAddressOf(&AbVerifySigTrampoline), nullptr,
      AbAddressOf(&AbInspectTrampoline), nullptr));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "provider returned no archives";
    return result;
  }
  result.directory = blob.value("directory", std::string());
  result.payload_id = blob.value("payload_id", std::string());
  result.version_name = blob.value("version_name", std::string());
  result.version_code = blob.value("version_code", std::uint64_t{0});
  result.build_id = blob.value("build_id", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

ExpectedPayloadIdentity ExactPayloadIdentity(
    const SupportedPayloadProfile& profile) {
  return {profile.version_name, profile.version_code, profile.elf_build_id};
}

}  // namespace melon::update
