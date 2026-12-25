#include "update/payload_store.h"

#include "update/file_lock.h"
#include "update/state_file.h"

#define JSON_NOEXCEPTION 1
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#if defined(__linux__)
#include <linux/fs.h>
#include <sys/ioctl.h>
#endif

#include <array>
#include <cctype>
#include <cerrno>
#include <chrono>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <nlohmann/json.hpp>
#include <set>
#include <string>
#include <utility>

#include "compat/file_digest_record.h"
#include "compat/guest_abi.h"
#include "melon/scoped_file_descriptor.h"
#include "update/candidate_approval.h"
#include "update/compatibility_catalog.h"
#include "update/payload_integrity.h"

extern "C" {
int melon_ps_valid_payload_id(const char* value);
char* melon_ps_read_manifest(const char* path, int missing_ok);
char* melon_ps_garbage_candidates(const char* root, const char* keep_json);
char* melon_ps_activation_manifest(const char* input_json);
int melon_ps_same_content(const char* left_json, const char* right_json);
char* melon_ps_timestamp_suffix();
char* melon_ps_populate(const char* input_json);
char* melon_ps_persist_sha256(const char* contents, const char* library_sha256);
int melon_ps_clone_copy(const char* source, const char* destination);
int melon_ps_copy_tree(const char* source, const char* destination,
                       char** err_out);
int melon_ps_remove_tree(const char* path, uint64_t* freed_out);
int melon_ps_quarantine(const char* root, const char* payload,
                        const char* payload_id, char** err_out);
int melon_ps_recover_publication(const char* root, size_t fault_addr,
                                  void* fault_ctx, size_t verify_addr,
                                  void* verify_ctx, char** err_out);
int melon_ps_publish_activation(const char* root, const char* payload_id,
                                const unsigned char* contents,
                                size_t contents_len, size_t fault_addr,
                                void* fault_ctx, size_t verify_addr,
                                void* verify_ctx, char** err_out);
char* melon_ps_stage(const char* root, const char* prepared, size_t inspect_addr,
                      void* inspect_ctx, size_t verify_addr, void* verify_ctx);
char* melon_ps_promote(const char* root, const char* compatibility_manifest,
                        const char* payload_id, const char* guest_abi,
                        size_t verify_addr, void* verify_ctx, size_t fault_addr,
                        void* fault_ctx);
char* melon_ps_inspect_current(const char* root, size_t inspect_addr,
                               void* inspect_ctx);
char* melon_ps_rollback(const char* root, const char* compatibility_manifest,
                         const char* guest_abi, size_t verify_addr,
                         void* verify_ctx, size_t validate_addr,
                         void* validate_ctx);
char* melon_ps_promote_probation(const char* root,
                                  const char* compatibility_manifest,
                                  const char* runtime_binary,
                                  const char* payload_id,
                                  const char* candidate_profile,
                                  const char* candidate_compatibility,
                                  const char* canary_log1,
                                  const char* canary_log2,
                                  const char* guest_abi, size_t verify_addr,
                                  void* verify_ctx, size_t create_addr,
                                  void* create_ctx, size_t validate_addr,
                                  void* validate_ctx, size_t fault_addr,
                                  void* fault_ctx);
char* melon_ps_verify_current(const char* root,
                               const char* compatibility_manifest,
                               const char* digest_record_directory,
                               const char* guest_abi, size_t inspect_addr,
                               void* inspect_ctx, size_t remembered_addr,
                               void* remembered_ctx, size_t validate_addr,
                               void* validate_ctx);
int melon_ps_exact_supported(const char* profiles_json, uint64_t version_code,
                             const char* version_name, const char* build_id);
int melon_ps_write_atomic(const char* root, const char* destination,
                        const unsigned char* contents, size_t contents_len,
                        size_t fault_addr, void* fault_ctx, char** err_out);
int melon_ps_flush_filesystem(int fd);
int melon_ps_no_pending_recovery(const char* root, char** err_out);
char* melon_ps_remove_recovery(const char* path, int current_published,
                               const char* error_in);
void melon_state_free_string(char* text);
int melon_ps_acquire_lock(const char* root, char** err_out);
int melon_ps_verify_installed(const char* input_json, size_t inspect_addr,
                              void* inspect_ctx, size_t verify_addr,
                              void* verify_ctx);
char* melon_ps_collect_garbage(const char* input_json);
char* melon_ps_status_json(const char* input_json);
}

namespace melon::update {
namespace {

std::string TakePsString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_state_free_string(text);
  return result;
}


class StoreLock final {
 public:
  StoreLock(const std::filesystem::path& root, std::string* error) {
    char* error_message = nullptr;
    descriptor_ = melon_ps_acquire_lock(root.c_str(), &error_message);
    if (descriptor_ < 0 && error != nullptr) {
      *error = error_message != nullptr ? error_message
                                        : "cannot open payload store lock";
    }
    melon_state_free_string(error_message);
  }

  ~StoreLock() {
    if (descriptor_ >= 0) close(descriptor_);
  }

  explicit operator bool() const { return descriptor_ >= 0; }

 private:
  int descriptor_ = -1;
};

bool ValidPayloadId(std::string_view value) {
  const std::string text(value);
  return melon_ps_valid_payload_id(text.c_str()) != 0;
}

extern "C" int PsManifestFaultTrampoline(const char* destination, int phase,
                                         void* ctx) {
  const auto& fault = *static_cast<const ManifestWriteFault*>(ctx);
  if (!fault) return 0;
  return fault(destination != nullptr ? destination : "",
               static_cast<ManifestWritePhase>(phase))
             ? 1
             : 0;
}

extern "C" int PsVerifyInstalledTrampoline(const char* root,
                                           const char* payload_id,
                                           const char* contents, void* ctx);

size_t FaultAddress(const ManifestWriteFault& fault) {
  if (!fault) return 0;
  size_t address = 0;
  auto function = &PsManifestFaultTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

size_t VerifyAddress() {
  size_t address = 0;
  auto function = &PsVerifyInstalledTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

void* FaultContext(const ManifestWriteFault& fault) {
  return fault ? const_cast<ManifestWriteFault*>(&fault) : nullptr;
}

// Finishes a publication that was cut short, once the installed payload proves
// intact. Anything else stays pending. Called only while StoreLock is held.
// The orchestration lives in the Rust update-state crate; Populate/Verify
// arrive through the PsVerifyInstalledTrampoline callback above.
bool RecoverPublication(const std::filesystem::path& root,
                        const ManifestWriteFault& fault, std::string* error) {
  char* error_message = nullptr;
  const bool ok = melon_ps_recover_publication(
      root.c_str(), FaultAddress(fault), FaultContext(fault), VerifyAddress(),
      nullptr, &error_message) != 0;
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (!ok && error != nullptr) {
    *error = "previous_good recovery is pending";
  }
  return ok;
}

// Called only while StoreLock is held. A crash between the two manifest
// renames leaves the snapshot for RecoverPublication.
bool PublishActivation(const std::filesystem::path& root,
                       std::string_view payload_id, std::string_view contents,
                       const ManifestWriteFault& fault, std::string* error) {
  const std::string id(payload_id);
  char* error_message = nullptr;
  const bool ok = melon_ps_publish_activation(
      root.c_str(), id.c_str(),
      reinterpret_cast<const unsigned char*>(contents.data()), contents.size(),
      FaultAddress(fault), FaultContext(fault), VerifyAddress(), nullptr,
      &error_message) != 0;
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (!ok && error != nullptr) {
    *error = "cannot publish atomic payload manifest";
  }
  return ok;
}

}  // namespace

PayloadStore::PayloadStore(std::filesystem::path root,
                           std::filesystem::path compatibility_manifest,
                           std::filesystem::path runtime_binary,
                           ManifestWriteFault manifest_write_fault)
    : root_(std::move(root)),
      compatibility_manifest_(std::move(compatibility_manifest)),
      runtime_binary_(std::move(runtime_binary)),
      manifest_write_fault_(std::move(manifest_write_fault)) {}


nlohmann::json IntegrityToJson(const PayloadIntegrityResult& payload) {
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
          {"asset_file_count", payload.metadata.asset_file_count},
          {"asset_tree_sha256", payload.metadata.asset_tree_sha256}};
}

PayloadIntegrityResult IntegrityFromJson(const nlohmann::json& json) {
  PayloadIntegrityResult payload;
  payload.error = json.value("error", std::string());
  payload.payload_id = json.value("payload_id", std::string());
  payload.metadata.package_name = json.value("package_name", std::string());
  payload.metadata.version_name = json.value("version_name", std::string());
  payload.metadata.version_code = json.value("version_code", std::uint64_t{0});
  payload.metadata.build_id = json.value("build_id", std::string());
  payload.metadata.library_sha256 =
      json.value("library_sha256", std::string());
  payload.metadata.base_apk_sha256 =
      json.value("base_apk_sha256", std::string());
  payload.metadata.split_apk_sha256 =
      json.value("split_apk_sha256", std::string());
  payload.metadata.webrtc_library_sha256 =
      json.value("webrtc_library_sha256", std::string());
  payload.metadata.asset_file_count =
      json.value("asset_file_count", std::uint64_t{0});
  payload.metadata.asset_tree_sha256 =
      json.value("asset_tree_sha256", std::string());
  return payload;
}

extern "C" char* PsInspectTrampoline(const char* dir, void* /*ctx*/) {
  const auto payload =
      InspectPreparedPayload(dir != nullptr ? dir : std::filesystem::path());
  return strdup(IntegrityToJson(payload).dump().c_str());
}

extern "C" char* PsVerifyTrampoline(const char* dir, void* /*ctx*/) {
  const auto payload =
      VerifyPreparedPayload(dir != nullptr ? dir : std::filesystem::path());
  return strdup(IntegrityToJson(payload).dump().c_str());
}

extern "C" char* PsValidateApprovalTrampoline(const char* root,
                                              const char* contents,
                                              const char* payload_json,
                                              void* /*ctx*/) {
  const auto parsed =
      nlohmann::json::parse(payload_json != nullptr ? payload_json : "",
                            nullptr, false);
  const PayloadIntegrityResult payload =
      parsed.is_object() ? IntegrityFromJson(parsed)
                         : PayloadIntegrityResult{};
  CandidateApprovalResult approval;
  std::string error;
  const bool ok = ValidateCandidateApproval(
      root != nullptr ? root : std::filesystem::path(),
      contents != nullptr ? contents : "", payload, &approval, &error);
  const nlohmann::json doc = {{"error", ok ? std::string() : error},
                              {"profile", approval.profile.string()},
                              {"compatibility_manifest",
                               approval.compatibility_manifest.string()},
                              {"approval_receipt", approval.receipt.string()}};
  return strdup(doc.dump().c_str());
}

PayloadStoreResult StoreResultFromJson(const nlohmann::json& blob) {
  PayloadStoreResult result;
  result.payload_id = blob.value("payload_id", std::string());
  result.payload_directory =
      blob.value("payload_directory", std::string());
  result.host_abi_profile = blob.value("host_abi_profile", std::string());
  result.compatibility_manifest =
      blob.value("compatibility_manifest", std::string());
  result.approval_receipt = blob.value("approval_receipt", std::string());
  result.version_name = blob.value("version_name", std::string());
  result.version_code = blob.value("version_code", std::uint64_t{0});
  result.build_id = blob.value("build_id", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

size_t InspectAddress() {
  size_t address = 0;
  auto function = &PsInspectTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

size_t VerifyPayloadAddress() {
  size_t address = 0;
  auto function = &PsVerifyTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

size_t ValidateApprovalAddress() {
  size_t address = 0;
  auto function = &PsValidateApprovalTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

extern "C" int PsVerifyInstalledTrampoline(const char* root,
                                           const char* payload_id,
                                           const char* contents,
                                           void* /*ctx*/) {
  const nlohmann::json input = {
      {"root", root != nullptr ? root : ""},
      {"payload_id", payload_id != nullptr ? payload_id : ""},
      {"contents", contents != nullptr ? contents : ""}};
  return melon_ps_verify_installed(input.dump().c_str(), InspectAddress(),
                                   nullptr, VerifyPayloadAddress(), nullptr);
}

PayloadStoreResult StoreResultFromRust(char* raw) {
  if (raw == nullptr) {
    PayloadStoreResult result;
    result.error = "cannot inspect the payload store";
    return result;
  }
  const auto blob =
      nlohmann::json::parse(TakePsString(raw), nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    PayloadStoreResult result;
    result.error = "cannot inspect the payload store";
    return result;
  }
  return StoreResultFromJson(blob);
}

PayloadStoreResult PayloadStore::Stage(
    const std::filesystem::path& prepared_payload) {
  PayloadStoreResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  return StoreResultFromRust(melon_ps_stage(
      root_.c_str(), prepared_payload.c_str(), InspectAddress(), nullptr,
      VerifyPayloadAddress(), nullptr));
}

PayloadStoreResult PayloadStore::Promote(std::string_view payload_id) {
  PayloadStoreResult result;
  if (!ValidPayloadId(payload_id)) {
    result.error = "invalid payload ID";
    return result;
  }
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  const std::string id(payload_id);
  const std::string abi(compat::kGuestAbi);
  result = StoreResultFromRust(melon_ps_promote(
      root_.c_str(), compatibility_manifest_.c_str(), id.c_str(), abi.c_str(),
      VerifyPayloadAddress(), nullptr, FaultAddress(manifest_write_fault_),
      FaultContext(manifest_write_fault_)));
  return result;
}


extern "C" char* PsCreateApprovalTrampoline(const char* root,
                                            const char* payload_dir,
                                            const char* profile,
                                            const char* compat,
                                            const char* runtime,
                                            const char* log1, const char* log2,
                                            const char* payload_json,
                                            void* /*ctx*/) {
  CandidateApprovalOptions options;
  options.store_root = root != nullptr ? root : std::filesystem::path();
  options.payload_directory =
      payload_dir != nullptr ? payload_dir : std::filesystem::path();
  options.profile = profile != nullptr ? profile : std::filesystem::path();
  options.compatibility_manifest =
      compat != nullptr ? compat : std::filesystem::path();
  options.runtime_binary =
      runtime != nullptr ? runtime : std::filesystem::path();
  options.canary_logs = {log1 != nullptr ? log1 : "",
                         log2 != nullptr ? log2 : ""};
  const auto parsed =
      nlohmann::json::parse(payload_json != nullptr ? payload_json : "",
                            nullptr, false);
  const PayloadIntegrityResult payload =
      parsed.is_object() ? IntegrityFromJson(parsed)
                         : PayloadIntegrityResult{};
  const CandidateApprovalResult approval =
      CreateCandidateApproval(options, payload);
  const nlohmann::json doc = {{"error", approval.error},
                              {"generation", approval.generation},
                              {"profile", approval.profile.string()},
                              {"compatibility_manifest",
                               approval.compatibility_manifest.string()},
                              {"receipt", approval.receipt.string()}};
  return strdup(doc.dump().c_str());
}

extern "C" char* PsRememberedTrampoline(const char* record_dir,
                                       const char* path, void* /*ctx*/) {
  std::string error;
  const std::filesystem::path file_path =
      path != nullptr ? path : std::filesystem::path();
  const std::string digest = compat::RememberedFileDigest(
      record_dir != nullptr ? record_dir : std::filesystem::path(), file_path,
      [&] { return HashRegularFile(file_path, &error); });
  const nlohmann::json doc = {{"digest", digest}, {"error", error}};
  return strdup(doc.dump().c_str());
}

size_t CreateApprovalAddress() {
  size_t address = 0;
  auto function = &PsCreateApprovalTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

size_t RememberedAddress() {
  size_t address = 0;
  auto function = &PsRememberedTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

PayloadStoreResult PayloadStore::PromoteProbation(
    std::string_view payload_id, const std::filesystem::path& candidate_profile,
    const std::filesystem::path& candidate_compatibility,
    const std::array<std::filesystem::path, 2>& canary_logs) {
  PayloadStoreResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  const std::string abi(compat::kGuestAbi);
  const std::string id(payload_id);
  return StoreResultFromRust(melon_ps_promote_probation(
      root_.c_str(), compatibility_manifest_.c_str(),
      runtime_binary_.c_str(), id.c_str(), candidate_profile.c_str(),
      candidate_compatibility.c_str(), canary_logs[0].c_str(),
      canary_logs[1].c_str(), abi.c_str(), VerifyPayloadAddress(), nullptr,
      CreateApprovalAddress(), nullptr, ValidateApprovalAddress(), nullptr,
      FaultAddress(manifest_write_fault_),
      FaultContext(manifest_write_fault_)));
}

PayloadStoreResult PayloadStore::Import(
    const std::filesystem::path& prepared_payload) {
  PayloadStoreResult staged = Stage(prepared_payload);
  if (!staged) return staged;
  return Promote(staged.payload_id);
}

PayloadStoreResult PayloadStore::VerifyCurrent(
    const std::filesystem::path& digest_record_directory) {
  PayloadStoreResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  const std::string abi(compat::kGuestAbi);
  return StoreResultFromRust(melon_ps_verify_current(
      root_.c_str(), compatibility_manifest_.c_str(),
      digest_record_directory.c_str(), abi.c_str(), InspectAddress(), nullptr,
      RememberedAddress(), nullptr, ValidateApprovalAddress(), nullptr));
}

PayloadStoreResult PayloadStore::InspectCurrent() const {
  PayloadStoreResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  return StoreResultFromRust(
      melon_ps_inspect_current(root_.c_str(), InspectAddress(), nullptr));
}

PayloadStoreResult PayloadStore::Rollback() {
  PayloadStoreResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  const std::string abi(compat::kGuestAbi);
  return StoreResultFromRust(melon_ps_rollback(
      root_.c_str(), compatibility_manifest_.c_str(), abi.c_str(),
      VerifyPayloadAddress(), nullptr, ValidateApprovalAddress(), nullptr));
}

PayloadGarbageResult PayloadStore::CollectGarbage(
    const std::vector<std::string>& keep) {
  PayloadGarbageResult result;
  StoreLock lock(root_, &result.error);
  if (!lock) return result;
  nlohmann::json keep_json = nlohmann::json::array();
  for (const std::string& id : keep) {
    keep_json.push_back(id);
  }
  const nlohmann::json input = {{"root", root_.string()},
                                {"keep", std::move(keep_json)}};
  const auto blob = nlohmann::json::parse(
      TakePsString(melon_ps_collect_garbage(input.dump().c_str())), nullptr,
      false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "cannot inspect the payload store";
    return result;
  }
  result.error = blob.value("error", std::string());
  if (!result.error.empty()) return result;
  result.freed_bytes = blob.value("freed_bytes", std::uint64_t{0});
  const auto found = blob.find("removed");
  if (found != blob.end() && found->is_array()) {
    for (const auto& item : *found) {
      if (item.is_string()) result.removed.push_back(item.get<std::string>());
    }
  }
  return result;
}

std::string PayloadStore::StatusJson(std::string* output_error) const {
  std::string local_error;
  std::string* error = output_error != nullptr ? output_error : &local_error;
  StoreLock lock(root_, error);
  if (!lock) return {};
  const nlohmann::json input = {{"root", root_.string()}};
  const auto blob = nlohmann::json::parse(
      TakePsString(melon_ps_status_json(input.dump().c_str())), nullptr,
      false);
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "cannot inspect the payload store";
    return {};
  }
  *error = blob.value("error", std::string());
  return blob.value("json", std::string());
}

}  // namespace melon::update
