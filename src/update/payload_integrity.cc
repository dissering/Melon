// SPDX-License-Identifier: Apache-2.0

// SHA-256 hashing (text/file/asset-tree) and prepared-payload
// inspection live in the Rust payload-integrity crate
// (crates/payload-integrity); this file is the thin C++ wrapper behind
// the unchanged header API. The opaque Rust digest rides in context_;
// VerifyPreparedPayload's digest-record orchestration stays here.
#include "update/payload_integrity.h"

#include <nlohmann/json.hpp>
#include <string>
#include <utility>
#include <vector>

#include "compat/file_digest_record.h"
#include "compat/guest_abi.h"

extern "C" {
void* melon_pi_digest_new();
int melon_pi_digest_update(void* digest, const unsigned char* data,
                           size_t size);
char* melon_pi_digest_final_hex(void* digest, size_t max_chars);
void melon_pi_digest_free(void* digest);
char* melon_pi_hash_text(const unsigned char* data, size_t size,
                         size_t max_hex_chars);
char* melon_pi_hash_file(const char* path, char** err_out);
char* melon_pi_hash_tree(const char* path, uint64_t* count_out,
                         char** err_out);
char* melon_pi_inspect(const char* directory, const char* split_apk_file,
                       const char* split_hash_key);
void melon_pi_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_pi_free_string(text);
  return result;
}

bool TakeError(char* error_message, std::string* error) {
  if (error_message == nullptr) return false;
  if (error != nullptr) *error = error_message;
  melon_pi_free_string(error_message);
  return true;
}

}  // namespace

FileDigest::FileDigest()
    : context_(reinterpret_cast<evp_md_ctx_st*>(melon_pi_digest_new())) {}

FileDigest::~FileDigest() {
  if (context_ != nullptr) {
    melon_pi_digest_free(context_);
    context_ = nullptr;
  }
}

bool FileDigest::Update(const void* data, std::size_t size) {
  if (size == 0) return context_ != nullptr;
  return context_ != nullptr && data != nullptr &&
         melon_pi_digest_update(
             context_, reinterpret_cast<const unsigned char*>(data), size) != 0;
}

bool FileDigest::Update(std::string_view bytes) {
  return Update(bytes.data(), bytes.size());
}

std::string FileDigest::FinalHex(std::size_t max_chars) {
  if (context_ == nullptr) return {};
  return TakeString(melon_pi_digest_final_hex(context_, max_chars));
}

std::string HashText(std::string_view text, std::size_t max_hex_chars,
                     std::string* error) {
  (void)error;
  return TakeString(melon_pi_hash_text(
      reinterpret_cast<const unsigned char*>(text.data()), text.size(),
      max_hex_chars));
}

std::string HashText(std::string_view text, std::string* error) {
  return HashText(text, 64, error);
}

std::string HashRegularFile(const std::filesystem::path& path,
                            std::string* output_error) {
  char* error_message = nullptr;
  char* hex = melon_pi_hash_file(path.c_str(), &error_message);
  if (hex == nullptr) {
    if (!TakeError(error_message, output_error) && output_error != nullptr) {
      *output_error = "cannot hash regular file: " + path.string();
    }
    return {};
  }
  return TakeString(hex);
}

std::string HashAssetTree(const std::filesystem::path& root,
                          std::size_t* file_count, std::string* output_error) {
  uint64_t count = 0;
  char* error_message = nullptr;
  char* hex = melon_pi_hash_tree(root.c_str(), &count, &error_message);
  if (hex == nullptr) {
    if (!TakeError(error_message, output_error) && output_error != nullptr) {
      *output_error = "cannot enumerate asset tree";
    }
    return {};
  }
  if (file_count != nullptr) *file_count = static_cast<std::size_t>(count);
  return TakeString(hex);
}

PayloadIntegrityResult InspectPreparedPayload(
    const std::filesystem::path& directory) {
  PayloadIntegrityResult result;
  const std::string split_file(compat::kGuestSplitApkFile);
  const std::string split_key(compat::kGuestSplitApkHashKey);
  const std::string contents = TakeString(melon_pi_inspect(
      directory.c_str(), split_file.c_str(), split_key.c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "payload metadata schema is invalid";
    return result;
  }
  result.error = blob.value("error", std::string());
  result.payload_id = blob.value("payload_id", std::string());
  result.metadata.package_name = blob.value("package_name", std::string());
  result.metadata.version_name = blob.value("version_name", std::string());
  result.metadata.version_code = blob.value("version_code", std::uint64_t{0});
  result.metadata.build_id = blob.value("build_id", std::string());
  result.metadata.library_sha256 = blob.value("library_sha256", std::string());
  result.metadata.base_apk_sha256 = blob.value("base_apk_sha256", std::string());
  result.metadata.split_apk_sha256 = blob.value("split_apk_sha256", std::string());
  result.metadata.webrtc_library_sha256 =
      blob.value("webrtc_library_sha256", std::string());
  result.metadata.asset_file_count =
      blob.value("asset_file_count", std::uint64_t{0});
  result.metadata.asset_tree_sha256 =
      blob.value("asset_tree_sha256", std::string());
  return result;
}

PayloadIntegrityResult VerifyPreparedPayload(
    const std::filesystem::path& directory,
    const std::filesystem::path& digest_record_directory) {
  PayloadIntegrityResult result = InspectPreparedPayload(directory);
  if (!result) return result;
  std::vector<std::pair<std::filesystem::path, std::string>> files = {
      {"libroblox.so", result.metadata.library_sha256},
      {"sober_apk/base.apk", result.metadata.base_apk_sha256},
      {std::filesystem::path("sober_apk") / compat::kGuestSplitApkFile,
       result.metadata.split_apk_sha256},
  };
  if (!result.metadata.webrtc_library_sha256.empty()) {
    files.emplace_back("librobloxwebrtc.so",
                       result.metadata.webrtc_library_sha256);
  }
  for (const auto& [relative, expected] : files) {
    const std::filesystem::path path = directory / relative;
    const std::string actual = compat::RememberedFileDigest(
        digest_record_directory, path,
        [&] { return HashRegularFile(path, &result.error); });
    if (!result.error.empty()) return result;
    if (actual != expected) {
      result.error = "payload hash mismatch: " + relative.string();
      return result;
    }
  }
  std::size_t count = 0;
  const std::string tree =
      HashAssetTree(directory / "assets", &count, &result.error);
  if (!result.error.empty()) return result;
  if (count != result.metadata.asset_file_count ||
      tree != result.metadata.asset_tree_sha256) {
    result.error = "payload asset tree does not match metadata";
    return result;
  }
  return result;
}

}  // namespace melon::update
