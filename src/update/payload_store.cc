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
    std::error_code filesystem_error;
    std::filesystem::create_directories(root / "payloads", filesystem_error);
    if (filesystem_error) {
      *error = "cannot create payload store";
      return;
    }
    descriptor_ = open((root / ".payload-store.lock").c_str(),
                       O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600);
    std::string lock_error = "cannot open payload store lock";
    if (descriptor_ < 0 ||
        !LockExclusiveWithin(descriptor_, std::chrono::seconds(30),
                             "payload store lock", &lock_error)) {
      *error = lock_error;
      if (descriptor_ >= 0) close(descriptor_);
      descriptor_ = -1;
    }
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

std::string ReadRegular(const std::filesystem::path& path, std::size_t maximum,
                        std::string* error, bool missing_ok = false) {
  const int descriptor = open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
  if (descriptor < 0) {
    if (missing_ok && errno == ENOENT) return {};
    *error = "cannot open payload-store file: " + path.string();
    return {};
  }
  struct stat metadata = {};
  if (fstat(descriptor, &metadata) != 0 || !S_ISREG(metadata.st_mode) ||
      metadata.st_size < 0 ||
      static_cast<std::uintmax_t>(metadata.st_size) > maximum) {
    close(descriptor);
    *error = "payload-store file is not a bounded regular file";
    return {};
  }
  std::string contents;
  contents.reserve(static_cast<std::size_t>(metadata.st_size));
  std::array<char, 16U * 1024U> buffer{};
  while (true) {
    const ssize_t bytes = read(descriptor, buffer.data(), buffer.size());
    if (bytes == 0) break;
    if (bytes < 0) {
      if (errno == EINTR) continue;
      close(descriptor);
      *error = "cannot read payload-store file";
      return {};
    }
    contents.append(buffer.data(), static_cast<std::size_t>(bytes));
  }
  close(descriptor);
  return contents;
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

bool WriteAtomic(const std::filesystem::path& root,
                 const std::filesystem::path& destination,
                 std::string_view contents, std::string* error,
                 const ManifestWriteFault& fault = {}) {
  size_t fault_address = 0;
  if (fault) {
    auto function = &PsManifestFaultTrampoline;
    std::memcpy(&fault_address, &function, sizeof(fault_address));
  }
  char* error_message = nullptr;
  const int ok = melon_ps_write_atomic(
      root.c_str(), destination.c_str(),
      reinterpret_cast<const unsigned char*>(contents.data()), contents.size(),
      fault_address,
      fault ? const_cast<ManifestWriteFault*>(&fault) : nullptr,
      &error_message);
  if (ok != 0) return true;
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (error != nullptr) {
    *error = "cannot create atomic payload manifest";
  }
  return false;
}

// One flush covers every file, directory entry and rename of a payload, where
// an fsync per file would cost a slow disk one wait for each asset.
bool FlushFilesystem(int descriptor) {
  return melon_ps_flush_filesystem(descriptor) != 0;
}

// CopyTree publishes payloads read-only, so the directories have to be made
// writable again before anything in them can be unlinked.
bool RemovePayloadTree(const std::filesystem::path& payload,
                       std::uintmax_t* freed_bytes) {
  uint64_t freed = 0;
  const bool ok =
      melon_ps_remove_tree(payload.c_str(), freed_bytes != nullptr ? &freed : nullptr) != 0;
  if (ok && freed_bytes != nullptr) *freed_bytes += freed;
  return ok;
}

nlohmann::json MetadataContentJson(const PayloadMetadata& metadata) {
  return {{"library_sha256", metadata.library_sha256},
          {"base_apk_sha256", metadata.base_apk_sha256},
          {"split_apk_sha256", metadata.split_apk_sha256},
          {"webrtc_library_sha256", metadata.webrtc_library_sha256},
          {"asset_tree_sha256", metadata.asset_tree_sha256},
          {"asset_file_count", metadata.asset_file_count}};
}

bool SamePayloadContent(const PayloadMetadata& left,
                        const PayloadMetadata& right) {
  return melon_ps_same_content(MetadataContentJson(left).dump().c_str(),
                               MetadataContentJson(right).dump().c_str()) != 0;
}

std::string TimestampSuffix() {
  return TakePsString(melon_ps_timestamp_suffix());
}

bool QuarantinePayloadCollision(const std::filesystem::path& root,
                                const std::filesystem::path& payload,
                                std::string_view payload_id,
                                std::string* error) {
  const std::string id(payload_id);
  char* error_message = nullptr;
  if (melon_ps_quarantine(root.c_str(), payload.c_str(), id.c_str(),
                          &error_message) != 0) {
    return true;
  }
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (error != nullptr) {
    *error = "cannot quarantine corrupt payload collision";
  }
  return false;
}

// A payload tree is several hundred MiB. On a copy-on-write filesystem a
// reflink shares the extents instead of duplicating them, and copy_file_range
// keeps the bytes inside the kernel; both fall back to an ordinary copy.
// A hard link is deliberately not used: CopyTree makes the result read-only
// while the source stays writable, and a shared inode would break that.
bool CloneOrCopyFile(const std::filesystem::path& source,
                     const std::filesystem::path& destination) {
  return melon_ps_clone_copy(source.c_str(), destination.c_str()) != 0;
}

bool CopyTree(const std::filesystem::path& source,
              const std::filesystem::path& destination, std::string* error) {
  char* error_message = nullptr;
  if (melon_ps_copy_tree(source.c_str(), destination.c_str(),
                         &error_message) != 0) {
    return true;
  }
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (error != nullptr) {
    *error = "cannot copy payload into immutable store";
  }
  return false;
}

struct ManifestIdentity {
  std::string payload_id;
  std::string contents;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

ManifestIdentity ReadManifest(const std::filesystem::path& path,
                              bool missing_ok = false) {
  ManifestIdentity result;
  const std::string contents = TakePsString(
      melon_ps_read_manifest(path.c_str(), missing_ok ? 1 : 0));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "active payload manifest is invalid";
    return result;
  }
  result.payload_id = blob.value("payload_id", std::string());
  result.contents = blob.value("contents", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

bool ExactSupported(const std::filesystem::path& compatibility,
                    const PayloadMetadata& metadata, std::string* error) {
  const CompatibilityCatalogResult catalog =
      LoadCompatibilityCatalog(compatibility);
  if (!catalog) {
    *error = catalog.error;
    return false;
  }
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : catalog.profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const bool found =
      melon_ps_exact_supported(profiles_json.dump().c_str(),
                               metadata.version_code,
                               metadata.version_name.c_str(),
                               metadata.build_id.c_str()) != 0;
  if (!found) {
    *error = "payload is not an exact default-supported profile";
    return false;
  }
  return true;
}

nlohmann::json ActivationManifestJson(
    const PayloadIntegrityResult& payload, const std::string& generation) {
  const std::string input = nlohmann::json{
      {"payload_id", payload.payload_id},
      {"version_name", payload.metadata.version_name},
      {"version_code", payload.metadata.version_code},
      {"elf_build_id", payload.metadata.build_id},
      {"payload_sha256", payload.metadata.library_sha256},
      {"activated_at_epoch",
       std::chrono::duration_cast<std::chrono::seconds>(
           std::chrono::system_clock::now().time_since_epoch())
           .count()},
      {"generation", generation},
  }.dump();
  const auto manifest = nlohmann::json::parse(
      TakePsString(melon_ps_activation_manifest(input.c_str())), nullptr,
      false);
  return manifest.is_object() ? manifest : nlohmann::json::object();
}

nlohmann::json ActivationManifest(const PayloadIntegrityResult& payload) {
  return ActivationManifestJson(payload, "");
}

nlohmann::json ProbationActivationManifest(
    const PayloadIntegrityResult& payload,
    const CandidateApprovalResult& approval) {
  return ActivationManifestJson(payload, approval.generation);
}

bool PopulateInspectedResult(
    const std::filesystem::path& root, const ManifestIdentity& manifest,
    PayloadStoreResult* result,
    PayloadIntegrityResult* verified_payload = nullptr) {
  // Validation/merging logic lives in the Rust update-state crate; the
  // payload inspection itself stays a direct call.
  result->payload_id = manifest.payload_id;
  result->payload_directory = root / "payloads" / result->payload_id;
  const PayloadIntegrityResult payload =
      InspectPreparedPayload(result->payload_directory);
  const nlohmann::json input = {
      {"root", root.string()},
      {"manifest",
       {{"payload_id", manifest.payload_id},
        {"contents", manifest.contents}}},
      {"inspect",
       {{"error", payload.error},
        {"payload_id", payload.payload_id},
        {"version_name", payload.metadata.version_name},
        {"version_code", payload.metadata.version_code},
        {"build_id", payload.metadata.build_id},
        {"library_sha256", payload.metadata.library_sha256}}},
  };
  const std::string contents =
      TakePsString(melon_ps_populate(input.dump().c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result->error = "active payload manifest is invalid";
    return false;
  }
  result->version_name = blob.value("version_name", std::string());
  result->version_code = blob.value("version_code", std::uint64_t{0});
  result->build_id = blob.value("build_id", std::string());
  result->host_abi_profile = blob.value("host_abi_profile", std::string());
  result->compatibility_manifest =
      blob.value("compatibility_manifest", std::string());
  result->approval_receipt = blob.value("approval_receipt", std::string());
  result->error = blob.value("error", std::string());
  if (!result->error.empty()) return false;
  if (verified_payload != nullptr) *verified_payload = payload;
  return true;
}

bool PersistPayloadSha256(const std::filesystem::path& root,
                          const ManifestIdentity& manifest,
                          const PayloadIntegrityResult& payload,
                          std::string* error) {
  const std::string contents = TakePsString(melon_ps_persist_sha256(
      manifest.contents.c_str(), payload.metadata.library_sha256.c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "active payload manifest is invalid";
    return false;
  }
  *error = blob.value("error", std::string());
  if (!error->empty()) return false;
  if (!blob.value("needs_write", false)) return true;
  return WriteAtomic(root, root / "current.json",
                     blob.value("contents", std::string()), error);
}

constexpr const char* kPreviousRecovery = ".previous_good-recovery.json";
constexpr const char* kAbsentRecovery = ".previous_good-recovery.absent";

// Inspect the directory entry itself: a dangling symlink is also a pending
// recovery artifact, and an inspection failure must never authorize deletion.
bool NoPendingRecovery(const std::filesystem::path& root, std::string* error) {
  char* error_message = nullptr;
  if (melon_ps_no_pending_recovery(root.c_str(), &error_message) != 0) {
    return true;
  }
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  } else if (error != nullptr) {
    *error = "previous_good recovery is pending";
  }
  return false;
}

bool RemoveRecovery(const std::filesystem::path& recovery, std::string* error,
                    bool current_published = false) {
  const std::string contents = TakePsString(melon_ps_remove_recovery(
      recovery.c_str(), current_published ? 1 : 0,
      (error != nullptr ? *error : "").c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return false;
  if (error != nullptr) *error = blob.value("error", std::string());
  return blob.value("ok", false);
}

extern "C" int PsVerifyInstalledTrampoline(const char* root,
                                           const char* payload_id,
                                           const char* contents,
                                           void* /*ctx*/) {
  ManifestIdentity manifest;
  manifest.payload_id = payload_id != nullptr ? payload_id : "";
  manifest.contents = contents != nullptr ? contents : "";
  PayloadStoreResult installed;
  const std::filesystem::path root_path =
      root != nullptr ? root : std::filesystem::path();
  if (!PopulateInspectedResult(root_path, manifest, &installed)) {
    return 0;
  }
  return VerifyPreparedPayload(installed.payload_directory) ? 1 : 0;
}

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
  // Every start gets here, and recovery hashes the whole installed payload, so
  // that is left to the next publication.
  if (!NoPendingRecovery(root_, &result.error)) return result;
  // Candidate selection lives in the Rust update-state crate; tree
  // removal below stays here.
  nlohmann::json keep_json = nlohmann::json::array();
  for (const std::string& id : keep) {
    keep_json.push_back(id);
  }
  const std::string contents = TakePsString(melon_ps_garbage_candidates(
      root_.c_str(), keep_json.dump().c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "cannot inspect the payload store";
    return result;
  }
  result.error = blob.value("error", std::string());
  if (!result.error.empty()) return result;
  std::vector<std::filesystem::path> superseded;
  if (blob.contains("candidates") && blob["candidates"].is_array()) {
    for (const auto& candidate : blob["candidates"]) {
      if (candidate.is_string()) {
        superseded.emplace_back(candidate.get<std::string>());
      }
    }
  }
  for (const std::filesystem::path& payload : superseded) {
    if (RemovePayloadTree(payload, &result.freed_bytes)) {
      result.removed.push_back(payload.filename().string());
    }
  }
  return result;
}

std::string PayloadStore::StatusJson(std::string* output_error) const {
  std::string local_error;
  std::string* error = output_error != nullptr ? output_error : &local_error;
  StoreLock lock(root_, error);
  if (!lock) return {};
  const ManifestIdentity current = ReadManifest(root_ / "current.json", true);
  const ManifestIdentity previous =
      ReadManifest(root_ / "previous_good.json", true);
  if (!current.error.empty() || !previous.error.empty()) {
    *error = !current.error.empty() ? current.error : previous.error;
    return {};
  }
  nlohmann::json document;
  document["updates"] = ReadStateFile(root_ / "update.json");
  document["current"] =
      current.contents.empty()
          ? nlohmann::json(nullptr)
          : nlohmann::json::parse(current.contents, nullptr, false, true);
  document["previous_good"] =
      previous.contents.empty()
          ? nlohmann::json(nullptr)
          : nlohmann::json::parse(previous.contents, nullptr, false, true);
  return document.dump(2) + "\n";
}

}  // namespace melon::update
