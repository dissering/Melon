// SPDX-License-Identifier: Apache-2.0

// Candidate approval creation/validation and payload fingerprinting
// live in the Rust candidate-approval crate (crates/candidate-approval);
// this file is the thin C++ wrapper behind the unchanged header API.
#include "update/candidate_approval.h"

#include <nlohmann/json.hpp>
#include <string>

#include "compat/guest_abi.h"

extern "C" {
char* melon_ca_create(const char* input_json);
char* melon_ca_validate(const char* input_json);
char* melon_ca_fingerprint(const char* input_json);
void melon_ca_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeCaString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_ca_free_string(text);
  return result;
}

nlohmann::json PayloadJson(const PayloadIntegrityResult& payload) {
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

std::string SplitKey() { return std::string(compat::kGuestSplitApkHashKey); }

nlohmann::json ParseBlob(const std::string& contents) {
  return nlohmann::json::parse(contents, nullptr, false);
}

}  // namespace

std::string PayloadRuntimeFingerprint(
    const std::filesystem::path& payload_directory,
    const PayloadIntegrityResult& payload, std::string* error) {
  const nlohmann::json input = {{"payload_directory",
                                 payload_directory.string()},
                                {"payload", PayloadJson(payload)},
                                {"split_apk_hash_key", SplitKey()}};
  const auto blob =
      ParseBlob(TakeCaString(melon_ca_fingerprint(input.dump().c_str())));
  if (blob.is_discarded() || !blob.is_object()) {
    if (error != nullptr) *error = "cannot fingerprint an invalid payload";
    return {};
  }
  if (error != nullptr) {
    *error = blob.value("error", std::string());
    if (!error->empty()) return {};
  }
  return blob.value("fingerprint", std::string());
}

CandidateApprovalResult CreateCandidateApproval(
    const CandidateApprovalOptions& options,
    const PayloadIntegrityResult& verified_payload) {
  const nlohmann::json input = {
      {"store_root", options.store_root.string()},
      {"payload_directory", options.payload_directory.string()},
      {"profile", options.profile.string()},
      {"compatibility_manifest", options.compatibility_manifest.string()},
      {"runtime_binary", options.runtime_binary.string()},
      {"canary_log1", options.canary_logs[0].string()},
      {"canary_log2", options.canary_logs[1].string()},
      {"split_apk_hash_key", SplitKey()},
      {"payload", PayloadJson(verified_payload)},
  };
  CandidateApprovalResult result;
  const auto blob =
      ParseBlob(TakeCaString(melon_ca_create(input.dump().c_str())));
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "candidate approval requires a preverified exact payload";
    return result;
  }
  result.generation = blob.value("generation", std::string());
  result.profile = blob.value("profile", std::string());
  result.compatibility_manifest =
      blob.value("compatibility_manifest", std::string());
  result.receipt = blob.value("receipt", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

bool ValidateCandidateApproval(const std::filesystem::path& store_root,
                               std::string_view activation_json,
                               const PayloadIntegrityResult& payload,
                               CandidateApprovalResult* approval,
                               std::string* error) {
  const nlohmann::json input = {{"store_root", store_root.string()},
                                {"activation_json", std::string(activation_json)},
                                {"split_apk_hash_key", SplitKey()},
                                {"payload", PayloadJson(payload)}};
  const auto blob =
      ParseBlob(TakeCaString(melon_ca_validate(input.dump().c_str())));
  if (blob.is_discarded() || !blob.is_object()) {
    if (error != nullptr) *error = "approved payload manifest has invalid approval references";
    return false;
  }
  if (approval != nullptr) {
    approval->generation = blob.value("generation", std::string());
    approval->profile = blob.value("profile", std::string());
    approval->compatibility_manifest =
        blob.value("compatibility_manifest", std::string());
    approval->receipt = blob.value("receipt", std::string());
  }
  const std::string validation_error = blob.value("error", std::string());
  if (!validation_error.empty()) {
    if (error != nullptr) *error = validation_error;
    return false;
  }
  return true;
}

}  // namespace melon::update
