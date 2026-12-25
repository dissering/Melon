#include "update/update_coordinator.h"

#include <fcntl.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <map>
#include <memory>
#include <optional>
#include <set>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "compat/elf_build_id.h"
#include "compat/file_digest_record.h"
#include "compat/guest_abi.h"
#include "update/apk_bundle.h"
#include "update/apk_provider.h"
#include "update/file_lock.h"
#include "update/apkpure_provider.h"
#include "update/github_provider.h"
#include "update/compatibility_catalog.h"
#include "update/host_abi_deriver.h"
#include "update/payload_integrity.h"
#include "update/payload_store.h"
#include "update/pinned_apk_provider.h"
#include "update/readiness_canary.h"
#include "update/state_file.h"
#include "update/unsafe_latest_runner.h"
#include "update/update_config.h"
#include "update/zip_archive.h"

struct RunOpsTable {
  size_t check_latest;
  void* check_ctx;
  size_t inspect_current;
  void* inspect_ctx;
  size_t verify_current;
  void* verify_ctx;
  size_t rollback;
  void* rollback_ctx;
  size_t find_staged;
  void* find_ctx;
  size_t download_candidate;
  void* download_ctx;
  size_t add_voice;
  void* add_voice_ctx;
  size_t resolve_ref;
  void* resolve_ctx;
  size_t derive;
  void* derive_ctx;
  size_t promote_candidate;
  void* promote_ctx;
  size_t new_native_libs;
  void* new_native_libs_ctx;
  size_t rejection_key;
  void* rejection_key_ctx;
  size_t runtime_id;
  void* runtime_id_ctx;
  size_t needs_repair;
  void* needs_repair_ctx;
  size_t lacks_fmod;
  void* lacks_fmod_ctx;
  size_t garbage;
  void* garbage_ctx;
  size_t reference_ids;
  void* reference_ids_ctx;
  size_t save_state;
  void* save_state_ctx;
  size_t unsafe_latest;
  void* unsafe_ctx;
  size_t progress;
  void* progress_ctx;
};

extern "C" {
char* melon_uc_retry_store(const char* state_json, const char* data_root,
                           int64_t now);
char* melon_uc_stored_version(const char* value_json);
char* melon_uc_download_candidate(const char* input_json, size_t download_addr,
                                  void* download_ctx, size_t stage_addr,
                                  void* stage_ctx, size_t progress_addr,
                                  void* progress_ctx);
char* melon_uc_resolve_reference_full(const char* input_json,
                                      size_t inspect_addr, void* inspect_ctx,
                                      size_t sidecar_addr, void* sidecar_ctx,
                                      size_t write_state_addr,
                                      void* write_state_ctx,
                                      size_t download_addr, void* download_ctx);
char* melon_uc_promote_candidate(const char* input_json, size_t canary_addr,
                                 void* canary_ctx, size_t promote_addr,
                                 void* promote_ctx, size_t progress_addr,
                                 void* progress_ctx);
char* melon_uc_unsafe_latest(const char* input_json, size_t check_addr,
                              void* check_ctx, size_t find_addr,
                              void* find_ctx, size_t download_addr,
                              void* download_ctx, size_t voice_addr,
                              void* voice_ctx, size_t resolve_addr,
                              void* resolve_ctx, size_t derive_addr,
                              void* derive_ctx, size_t launch_addr,
                              void* launch_ctx, size_t progress_addr,
                              void* progress_ctx);
char* melon_uc_run_update(const char* input_json, const RunOpsTable* ops);
void melon_state_free_string(char* text);
char* melon_uc_plan_candidates(const char* input_json);
char* melon_uc_resolve_reference(const char* input_json);
char* melon_uc_locate_runtime(const char* updater);
int melon_uc_lacks_fmod(const char* text);
char* melon_uc_find_staged(const char* input_json, size_t inspect_addr,
                           void* inspect_ctx, size_t verify_addr,
                           void* verify_ctx);
char* melon_uc_new_native_libraries(const char* input_json, size_t list_addr,
                                    void* list_ctx);
int melon_uc_needs_repair(const char* input_json, size_t inspect_addr,
                          void* inspect_ctx, size_t list_addr, void* list_ctx);
char* melon_uc_add_missing_voice(const char* input_json, size_t inspect_addr,
                                 void* inspect_ctx, size_t list_addr,
                                 void* list_ctx, size_t prepare_addr,
                                 void* prepare_ctx, size_t stage_addr,
                                 void* stage_ctx);
char* melon_uc_rejection_key(const char* input_json, size_t runtime_addr,
                             void* runtime_ctx, size_t hash_text_addr,
                             void* hash_text_ctx, size_t hash_file_addr,
                             void* hash_file_ctx);
char* melon_uc_reference_payload_ids(const char* input_json);
}

namespace melon::update {
namespace {

std::string TakeUcString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_state_free_string(text);
  return result;
}

class UpdateLock final {
 public:
  UpdateLock(const std::filesystem::path& root, std::string* error) {
    std::error_code filesystem_error;
    std::filesystem::create_directories(root, filesystem_error);
    if (filesystem_error) {
      *error = "cannot create updater data root";
      return;
    }
    descriptor_ = open((root / ".native-update.lock").c_str(),
                       O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600);
    std::string lock_error = "cannot open native updater lock";
    if (descriptor_ < 0 ||
        !LockExclusiveWithin(descriptor_, std::chrono::minutes(10),
                             "Roblox updater lock", &lock_error)) {
      if (descriptor_ >= 0) close(descriptor_);
      descriptor_ = -1;
      *error = lock_error;
    }
  }

  ~UpdateLock() {
    if (descriptor_ >= 0) close(descriptor_);
  }

  explicit operator bool() const { return descriptor_ >= 0; }

 private:
  int descriptor_ = -1;
};

void Progress(int descriptor, std::string_view message) {
  if (descriptor < 0) return;
  const std::string packet = "P" + std::string(message);
  (void)send(descriptor, packet.data(), packet.size(), MSG_NOSIGNAL);
}

bool TraceFlagEnabled(const char* name) {
  const char* value = std::getenv(name);
  return value != nullptr && value[0] != '\0' && std::strcmp(value, "0") != 0;
}

bool UpdateTraceEnabled() {
  static const bool enabled = TraceFlagEnabled("MELON_UPDATE_TRACE") ||
                              TraceFlagEnabled("MELON_TRACE_ALL") ||
                              TraceFlagEnabled("MELON_FULL_TRACE");
  return enabled;
}

// A first install downloads, verifies, canaries, and promotes several hundred
// MiB. Without a per-stage breakdown there is no way to tell which stage owns
// the wall-clock time, so the timer reports one line per stage on request.
class StageTimer final {
 public:
  explicit StageTimer(std::string name)
      : name_(std::move(name)), start_(std::chrono::steady_clock::now()) {}

  ~StageTimer() { Report(); }

  StageTimer(const StageTimer&) = delete;
  StageTimer& operator=(const StageTimer&) = delete;

  void Report() {
    if (name_.empty()) return;
    if (UpdateTraceEnabled()) {
      const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(
          std::chrono::steady_clock::now() - start_);
      std::fprintf(stderr, "  [update] %s %lld ms\n", name_.c_str(),
                   static_cast<long long>(elapsed.count()));
    }
    name_.clear();
  }

 private:
  std::string name_;
  std::chrono::steady_clock::time_point start_;
};

// The update lock is held, so no live run owns one of these.
void RemoveStaleWorkspaces(const std::filesystem::path& parent) {
  std::error_code filesystem_error;
  std::vector<std::filesystem::path> stale;
  std::filesystem::directory_iterator iterator(
      parent, std::filesystem::directory_options::none, filesystem_error);
  const std::filesystem::directory_iterator end;
  while (!filesystem_error && iterator != end) {
    if (iterator->path().filename().string().rfind(".update-", 0) == 0) {
      stale.push_back(iterator->path());
    }
    iterator.increment(filesystem_error);
  }
  for (const std::filesystem::path& entry : stale) {
    std::error_code ignored;
    std::filesystem::remove_all(entry, ignored);
  }
}

ProviderVersion StoredVersion(const nlohmann::json& value) {
  const std::string contents =
      TakeUcString(melon_uc_stored_version(value.dump().c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    return {};
  }
  return {blob.value("version_name", std::string()),
          blob.value("version_code", std::uint64_t{0}), {}};
}

struct Candidate {
  PayloadStoreResult staged;
  ExpectedPayloadIdentity identity;
  bool exact_supported = false;
  std::filesystem::path profile;
  std::filesystem::path compatibility;
  std::string error;

  explicit operator bool() const { return error.empty() && staged; }
};

ProviderChain BuildProviderChain(const UpdatePaths& paths) {
  ProviderChain chain;
  if (!paths.compatibility_manifest.empty())
    chain.Add(std::make_unique<PinnedApkProvider>(paths.compatibility_manifest));
  chain.Add(std::make_unique<GitHubProvider>());
  chain.Add(std::make_unique<ApkPureProvider>());
  return chain;
}


nlohmann::json StoreResultJson(const PayloadStoreResult& result) {
  return {{"payload_id", result.payload_id},
          {"payload_directory", result.payload_directory.string()},
          {"host_abi_profile", result.host_abi_profile.string()},
          {"compatibility_manifest", result.compatibility_manifest.string()},
          {"approval_receipt", result.approval_receipt.string()},
          {"version_name", result.version_name},
          {"version_code", result.version_code},
          {"build_id", result.build_id},
          {"error", result.error}};
}

PayloadStoreResult StoreResultFromJson(const nlohmann::json& blob) {
  PayloadStoreResult result;
  if (!blob.is_object()) return result;
  result.payload_id = blob.value("payload_id", std::string());
  result.payload_directory = blob.value("payload_directory", std::string());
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
          {"asset_file_count", payload.metadata.asset_file_count},
          {"asset_tree_sha256", payload.metadata.asset_tree_sha256}};
}

Candidate DownloadCandidate(const ApkProvider* provider, PayloadStore* store,
                            const ExpectedPayloadIdentity& identity,
                            bool exact_supported, const UpdatePaths& paths,
                            const std::filesystem::path& workspace,
                            int progress_fd);

template <typename Function>
size_t UcAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

extern "C" void UcProgressTrampoline(const char* message, void* ctx) {
  Progress(*static_cast<const int*>(ctx), message != nullptr ? message : "");
}

struct DownloadOpsCtx {
  const ApkProvider* provider;
  ExpectedPayloadIdentity identity;
  std::filesystem::path signing_trust_manifest;
  std::filesystem::path workspace;
  int progress_fd;
  PreparedPayload prepared;
  std::size_t preparation = 0;
};

extern "C" char* UcDownloadTrampoline(const char* version_name,
                                      uint64_t version_code,
                                      const char* download_dir, void* ctx) {
  auto& ops = *static_cast<DownloadOpsCtx*>(ctx);
  const ProviderVersion version{version_name != nullptr ? version_name : "",
                                version_code, {}};
  const ProviderDownloadResult downloaded = ops.provider->DownloadVerified(
      version, download_dir != nullptr ? download_dir : std::filesystem::path(),
      ops.progress_fd,
      [&](const ProviderDownloadResult& archives) {
        Progress(ops.progress_fd, "Verifying Roblox...");
        ops.prepared = PreparePayloadFromArchives(
            archives.archives, ops.identity, ops.signing_trust_manifest,
            ops.workspace / ("prepare-" + std::to_string(++ops.preparation)),
            archives.source + "-native");
        return ops.prepared.error;
      });
  const nlohmann::json doc = {{"error", downloaded.error},
                              {"source", downloaded.source},
                              {"prepared_directory",
                               ops.prepared.directory.string()}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcStageTrampoline(const char* prepared_dir, void* ctx) {
  auto* store = static_cast<PayloadStore*>(ctx);
  const auto staged = store->Stage(
      prepared_dir != nullptr ? prepared_dir : std::filesystem::path());
  return strdup(StoreResultJson(staged).dump().c_str());
}

extern "C" char* UcInspectTrampoline(const char* dir, void* /*ctx*/) {
  const auto payload =
      InspectPreparedPayload(dir != nullptr ? dir : std::filesystem::path());
  return strdup(IntegrityJson(payload).dump().c_str());
}

extern "C" char* UcVerifyPreparedTrampoline(const char* path,
                                             const char* digest_dir,
                                             void* /*ctx*/) {
  const auto payload = VerifyPreparedPayload(
      path != nullptr ? path : std::filesystem::path(),
      digest_dir != nullptr ? digest_dir : std::filesystem::path());
  return strdup(IntegrityJson(payload).dump().c_str());
}

extern "C" char* UcListZipTrampoline(const char* path, void* /*ctx*/) {
  const auto listed =
      ListZipEntries(path != nullptr ? path : std::filesystem::path());
  nlohmann::json entries = nlohmann::json::array();
  for (const auto& entry : listed.entries) {
    entries.push_back(
        {{"name", entry.name}, {"directory", entry.directory}});
  }
  const nlohmann::json doc = {{"error", listed.error},
                              {"entries", std::move(entries)}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcPrepareTrampoline(const char* archives_json,
                                     const char* identity_json,
                                     const char* trust_manifest,
                                     const char* workspace,
                                     const char* source, void* /*ctx*/) {
  const auto archives_blob =
      nlohmann::json::parse(archives_json != nullptr ? archives_json : "",
                            nullptr, false);
  std::vector<std::filesystem::path> archives;
  if (archives_blob.is_array()) {
    for (const auto& item : archives_blob) {
      if (item.is_string()) archives.emplace_back(item.get<std::string>());
    }
  }
  const auto identity_blob =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  ExpectedPayloadIdentity identity;
  if (identity_blob.is_object()) {
    identity.version_name =
        identity_blob.value("version_name", std::string());
    identity.version_code =
        identity_blob.value("version_code", std::uint64_t{0});
    if (identity_blob.contains("exact_build_id") &&
        identity_blob["exact_build_id"].is_string()) {
      identity.exact_build_id =
          identity_blob["exact_build_id"].get<std::string>();
    }
  }
  const auto prepared = PreparePayloadFromArchives(
      archives, identity,
      trust_manifest != nullptr ? trust_manifest : std::filesystem::path(),
      workspace != nullptr ? workspace : std::filesystem::path(),
      source != nullptr ? source : "");
  const nlohmann::json doc = {{"error", prepared.error},
                              {"directory", prepared.directory.string()},
                              {"payload_id", prepared.payload_id}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcHashTextTrampoline(const char* text, size_t maximum,
                                      void* /*ctx*/) {
  return strdup(HashText(text != nullptr ? text : "", maximum).c_str());
}

extern "C" char* UcHashFileTrampoline(const char* path, void* /*ctx*/) {
  return strdup(HashRegularFile(path != nullptr
                                    ? path
                                    : std::filesystem::path())
                    .c_str());
}

extern "C" char* UcSidecarIdentityTrampoline(const char* path, void* /*ctx*/) {
  const auto identity = ReadHostAbiSidecarIdentity(
      path != nullptr ? path : std::filesystem::path());
  const nlohmann::json doc = {{"ok", static_cast<bool>(identity)},
                              {"elf_build_id", identity.elf_build_id}};
  return strdup(doc.dump().c_str());
}

extern "C" int UcWriteStateTrampoline(const char* path, const char* text,
                                      void* /*ctx*/) {
  const auto document = nlohmann::json::parse(
      text != nullptr ? text : "", nullptr, false);
  return WriteStateFile(path != nullptr ? path : std::filesystem::path(),
                        document)
             ? 1
             : 0;
}

struct ResolveOpsCtx {
  const ApkProvider* provider;
  PayloadStore* store;
  const UpdatePaths* paths;
  int progress_fd;
};

extern "C" char* UcDownloadCandidateTrampoline(const char* identity_json,
                                               int exact_supported,
                                               const char* workspace,
                                               void* ctx) {
  auto& ops = *static_cast<ResolveOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  ExpectedPayloadIdentity identity;
  if (parsed.is_object()) {
    identity.version_name = parsed.value("version_name", std::string());
    identity.version_code = parsed.value("version_code", std::uint64_t{0});
    if (parsed.contains("elf_build_id") &&
        parsed["elf_build_id"].is_string()) {
      identity.exact_build_id = parsed["elf_build_id"].get<std::string>();
    }
  }
  const Candidate downloaded = DownloadCandidate(
      ops.provider, ops.store, identity, exact_supported != 0, *ops.paths,
      workspace != nullptr ? workspace : std::filesystem::path(),
      ops.progress_fd);
  const nlohmann::json doc = {
      {"error", downloaded.error},
      {"exact_supported", downloaded.exact_supported},
      {"profile", downloaded.profile.string()},
      {"compatibility", downloaded.compatibility.string()},
      {"identity",
       {{"version_name", downloaded.identity.version_name},
        {"version_code", downloaded.identity.version_code},
        {"exact_build_id", downloaded.identity.exact_build_id.has_value()
                               ? nlohmann::json(*downloaded.identity.exact_build_id)
                               : nullptr}}},
      {"staged", StoreResultJson(downloaded.staged)},
  };
  return strdup(doc.dump().c_str());
}

struct PromoteOpsCtx {
  const UpdateRequest* request;
  PayloadStore* store;
};

extern "C" char* UcCanaryTrampoline(const char* options_json, void* ctx) {
  auto& ops = *static_cast<PromoteOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(options_json != nullptr ? options_json : "",
                            nullptr, false);
  CanaryOptions options;
  if (parsed.is_object()) {
    options.runtime_binary = parsed.value("runtime_binary", std::string());
    options.payload_directory =
        parsed.value("payload_directory", std::string());
    options.compatibility_manifest =
        parsed.value("compatibility_manifest", std::string());
    options.host_abi_profile =
        parsed.value("host_abi_profile", std::string());
    options.cache_root = parsed.value("cache_root", std::string());
    options.state_root = parsed.value("state_root", std::string());
    options.graphics_backend = static_cast<CanaryGraphicsBackend>(
        parsed.value("graphics_backend", 0));
  }
  options.spawn = ops.request->canary_spawn;
  const CanaryResult result = RunReadinessCanary(options);
  const nlohmann::json doc = {{"error", result.error},
                              {"log_path", result.log_path.string()},
                              {"spawn_error", result.spawn_error},
                              {"exit_code", result.exit_code},
                              {"teardown_crash", result.teardown_crash}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcPromoteTrampoline(const char* payload_id, int exact_supported,
                                     const char* profile, const char* compat,
                                     const char* log1, const char* log2,
                                     void* ctx) {
  auto& ops = *static_cast<PromoteOpsCtx*>(ctx);
  const std::string id = payload_id != nullptr ? payload_id : "";
  const PayloadStoreResult promoted =
      exact_supported != 0
          ? ops.store->Promote(id)
          : ops.store->PromoteProbation(
                id, profile != nullptr ? profile : std::filesystem::path(),
                compat != nullptr ? compat : std::filesystem::path(),
                {log1 != nullptr ? log1 : "", log2 != nullptr ? log2 : ""});
  return strdup(StoreResultJson(promoted).dump().c_str());
}

Candidate DownloadCandidate(const ApkProvider* provider, PayloadStore* store,
                            const ExpectedPayloadIdentity& identity,
                            bool exact_supported, const UpdatePaths& paths,
                            const std::filesystem::path& workspace,
                            int progress_fd) {
  DownloadOpsCtx ctx{provider, identity, paths.signing_trust_manifest,
                     workspace, progress_fd, {}, 0};
  const nlohmann::json input = {
      {"cache_root", paths.cache_root.string()},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"version_name", identity.version_name},
      {"version_code", identity.version_code},
      {"exact_build_id", identity.exact_build_id.has_value()
                             ? nlohmann::json(*identity.exact_build_id)
                             : nullptr},
      {"exact_supported", exact_supported},
  };
  const std::string contents = TakeUcString(melon_uc_download_candidate(
      input.dump().c_str(), UcAddressOf(&UcDownloadTrampoline), &ctx,
      UcAddressOf(&UcStageTrampoline), store, UcAddressOf(&UcProgressTrampoline),
      &progress_fd));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  Candidate result;
  result.identity = identity;
  result.exact_supported = exact_supported;
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "invalid GitHub version";
    return result;
  }
  if (blob.contains("staged") && blob["staged"].is_object()) {
    result.staged = StoreResultFromJson(blob["staged"]);
  }
  result.error = blob.value("error", std::string());
  return result;
}

struct ReferenceProfile {
  std::filesystem::path library;
  std::filesystem::path profile;
  std::vector<std::filesystem::path> compatibility_manifests;
  // libroblox.so of the shipped reference payload when the reference is a
  // different, machine-derived payload. Empty when it is not staged.
  std::filesystem::path runtime_fallback_library;
  std::string error;

  explicit operator bool() const {
    return error.empty() && !library.empty() && !profile.empty();
  }
};

// Library and sidecar are one unit: choosing the library by catalog order
// let the two drift apart as soon as a newer profile was added, and the pair
// then failed every derivation.
ReferenceProfile ResolveReference(
    const UpdatePaths& paths, const PayloadStoreResult& installed,
    const std::vector<SupportedPayloadProfile>& profiles,
    const ApkProvider* provider, PayloadStore* store,
    const std::filesystem::path& workspace, int progress_fd) {
  std::string reference_error;
  const std::vector<CatalogReference> references =
      LoadCatalogReferences(paths.compatibility_manifest, &reference_error);
  nlohmann::json references_json = nlohmann::json::array();
  for (const auto& reference : references) {
    references_json.push_back(
        {{"version_name", reference.profile.version_name},
         {"version_code", reference.profile.version_code},
         {"elf_build_id", reference.profile.elf_build_id},
         {"payload_id", reference.payload_id},
         {"sidecar", reference.sidecar}});
  }
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {
      {"compatibility_manifest", paths.compatibility_manifest.string()},
      {"data_root", paths.data_root.string()},
      {"workspace", workspace.string()},
      {"installed",
       {{"valid", static_cast<bool>(installed)},
        {"payload_id", installed.payload_id},
        {"payload_directory", installed.payload_directory.string()},
        {"host_abi_profile", installed.host_abi_profile.string()},
        {"compatibility_manifest", installed.compatibility_manifest.string()},
        {"build_id", installed.build_id}}},
      {"profiles", std::move(profiles_json)},
      {"references", std::move(references_json)},
      {"reference_error", reference_error},
  };
  ResolveOpsCtx ctx{provider, store, &paths, progress_fd};
  const std::string contents = TakeUcString(melon_uc_resolve_reference_full(
      input.dump().c_str(), UcAddressOf(&UcInspectTrampoline), nullptr,
      UcAddressOf(&UcSidecarIdentityTrampoline), nullptr,
      UcAddressOf(&UcWriteStateTrampoline), nullptr,
      UcAddressOf(&UcDownloadCandidateTrampoline), &ctx));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  ReferenceProfile result;
  if (blob.is_discarded() || !blob.is_object()) {
    result.error =
        "no catalog HostAbi reference matches a supported Roblox profile";
    return result;
  }
  result.library = blob.value("library", std::string());
  result.profile = blob.value("profile", std::string());
  result.runtime_fallback_library =
      blob.value("runtime_fallback_library", std::string());
  result.error = blob.value("error", std::string());
  if (blob.contains("compatibility_manifests") &&
      blob["compatibility_manifests"].is_array()) {
    for (const auto& item : blob["compatibility_manifests"]) {
      if (item.is_string()) {
        result.compatibility_manifests.emplace_back(item.get<std::string>());
      }
    }
  }
  return result;
}


struct UnsafeOpsCtx {
  const UpdatePaths* paths;
  const ApkProvider* provider;
  PayloadStore* store;
  const std::vector<SupportedPayloadProfile>* profiles;
  const PayloadStoreResult* installed;
  int progress_fd;
};

nlohmann::json CandidateJson(const Candidate& candidate) {
  return {{"error", candidate.error},
          {"exact_supported", candidate.exact_supported},
          {"profile", candidate.profile.string()},
          {"compatibility", candidate.compatibility.string()},
          {"identity",
           {{"version_name", candidate.identity.version_name},
            {"version_code", candidate.identity.version_code},
            {"exact_build_id",
             candidate.identity.exact_build_id.has_value()
                 ? nlohmann::json(*candidate.identity.exact_build_id)
                 : nullptr}}},
          {"staged", StoreResultJson(candidate.staged)}};
}

ExpectedPayloadIdentity IdentityFromJson(const nlohmann::json& json) {
  ExpectedPayloadIdentity identity;
  if (json.is_object()) {
    identity.version_name = json.value("version_name", std::string());
    identity.version_code = json.value("version_code", std::uint64_t{0});
    if (json.contains("exact_build_id") &&
        json["exact_build_id"].is_string()) {
      identity.exact_build_id = json["exact_build_id"].get<std::string>();
    }
  }
  return identity;
}

extern "C" char* UcCheckLatestTrampoline(void* ctx) {
  auto& ops = *static_cast<UnsafeOpsCtx*>(ctx);
  const ProviderVersion latest = ops.provider->CheckLatest();
  const nlohmann::json doc = {{"valid", static_cast<bool>(latest)},
                              {"error", latest.error},
                              {"version_name", latest.version_name},
                              {"version_code", latest.version_code}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcFindStagedTrampoline(const char* identity_json, int exact,
                                        void* ctx) {
  auto& ops = *static_cast<UnsafeOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  const nlohmann::json input = {
      {"data_root", ops.paths->data_root.string()},
      {"cache_root", ops.paths->cache_root.string()},
      {"identity", parsed},
      {"exact_supported", exact != 0},
      {"verify", true},
      {"digest_dir", std::string(compat::kFileDigestRecordDirectory)}};
  return strdup(TakeUcString(melon_uc_find_staged(
                     input.dump().c_str(),
                     UcAddressOf(&UcInspectTrampoline), nullptr,
                     UcAddressOf(&UcVerifyPreparedTrampoline), nullptr))
                    .c_str());
}

extern "C" char* UcUnsafeDownloadTrampoline(const char* identity_json,
                                            int exact_supported,
                                            const char* workspace,
                                            void* ctx) {
  auto& ops = *static_cast<UnsafeOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  const Candidate downloaded = DownloadCandidate(
      ops.provider, ops.store, IdentityFromJson(parsed), exact_supported != 0,
      *ops.paths, workspace != nullptr ? workspace : std::filesystem::path(),
      ops.progress_fd);
  return strdup(CandidateJson(downloaded).dump().c_str());
}

extern "C" char* UcAddVoiceTrampoline(const char* staged_json,
                                      const char* identity_json,
                                      const char* workspace, void* ctx) {
  auto& ops = *static_cast<UnsafeOpsCtx*>(ctx);
  const nlohmann::json input = {
      {"signing_trust_manifest", ops.paths->signing_trust_manifest.string()},
      {"staged",
       nlohmann::json::parse(staged_json != nullptr ? staged_json : "",
                             nullptr, false)},
      {"identity",
       nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                             nullptr, false)},
      {"workspace", workspace != nullptr ? workspace : ""},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  return strdup(TakeUcString(melon_uc_add_missing_voice(
                     input.dump().c_str(),
                     UcAddressOf(&UcInspectTrampoline), nullptr,
                     UcAddressOf(&UcListZipTrampoline), nullptr,
                     UcAddressOf(&UcPrepareTrampoline), nullptr,
                     UcAddressOf(&UcStageTrampoline), ops.store))
                    .c_str());
}

extern "C" char* UcResolveRefTrampoline(const char* workspace, void* ctx) {
  auto& ops = *static_cast<UnsafeOpsCtx*>(ctx);
  const ReferenceProfile reference = ResolveReference(
      *ops.paths, *ops.installed, *ops.profiles, ops.provider, ops.store,
      workspace != nullptr ? workspace : std::filesystem::path(),
      ops.progress_fd);
  nlohmann::json manifests = nlohmann::json::array();
  for (const auto& manifest : reference.compatibility_manifests) {
    manifests.push_back(manifest.string());
  }
  const nlohmann::json doc = {{"error", reference.error},
                              {"library", reference.library.string()},
                              {"profile", reference.profile.string()},
                              {"compatibility_manifests", std::move(manifests)},
                              {"runtime_fallback_library",
                               reference.runtime_fallback_library.string()}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcDeriveTrampoline(const char* options_json, void* /*ctx*/) {
  const auto parsed =
      nlohmann::json::parse(options_json != nullptr ? options_json : "",
                            nullptr, false);
  HostAbiDerivationOptions options;
  if (parsed.is_object()) {
    options.reference_library =
        parsed.value("reference_library", std::string());
    options.reference_profile =
        parsed.value("reference_profile", std::string());
    options.runtime_fallback_library =
        parsed.value("runtime_fallback_library", std::string());
    options.candidate_payload_directory =
        parsed.value("candidate_payload_directory", std::string());
    options.output_directory =
        parsed.value("output_directory", std::string());
    if (parsed.contains("reference_compatibility_manifests") &&
        parsed["reference_compatibility_manifests"].is_array()) {
      for (const auto& item : parsed["reference_compatibility_manifests"]) {
        if (item.is_string()) {
          options.reference_compatibility_manifests.emplace_back(
              item.get<std::string>());
        }
      }
    }
  }
  const HostAbiDerivationResult derived = DeriveHostAbiProfile(options);
  const nlohmann::json doc = {{"error", derived.error},
                              {"profile", derived.profile.string()},
                              {"compatibility_manifest",
                               derived.compatibility_manifest.string()}};
  return strdup(doc.dump().c_str());
}

extern "C" char* UcLaunchUnsafeTrampoline(const char* options_json,
                                          void* /*ctx*/) {
  const auto parsed =
      nlohmann::json::parse(options_json != nullptr ? options_json : "",
                            nullptr, false);
  UnsafeLatestRunOptions options;
  if (parsed.is_object()) {
    options.runtime_binary = parsed.value("runtime_binary", std::string());
    options.payload_directory =
        parsed.value("payload_directory", std::string());
    options.compatibility_manifest =
        parsed.value("compatibility_manifest", std::string());
    options.host_abi_profile =
        parsed.value("host_abi_profile", std::string());
  }
  const UnsafeLatestRunResult launched = RunUnsafeLatestCandidate(options);
  const nlohmann::json doc = {{"error", launched.error},
                              {"exit_code", launched.exit_code}};
  return strdup(doc.dump().c_str());
}

UpdateResult RunUnsafeLatest(
    const UpdatePaths& paths, const UpdateRequest& request,
    const std::vector<SupportedPayloadProfile>& profiles,
    const PayloadStoreResult& installed, PayloadStore* store,
    const ApkProvider& provider) {
  UnsafeOpsCtx ctx{&paths, &provider, store, &profiles, &installed,
                   request.progress_fd};
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {
      {"startup_preflight", request.startup_preflight},
      {"check_latest", request.check_latest},
      {"cache_root", paths.cache_root.string()},
      {"runtime_binary", paths.runtime_binary.string()},
      {"runtime_launcher", paths.runtime_launcher.string()},
      {"compatibility_manifest", paths.compatibility_manifest.string()},
      {"profiles", std::move(profiles_json)},
  };
  UpdateResult result;
  const std::string contents = TakeUcString(melon_uc_unsafe_latest(
      input.dump().c_str(), UcAddressOf(&UcCheckLatestTrampoline), &ctx,
      UcAddressOf(&UcFindStagedTrampoline), &ctx,
      UcAddressOf(&UcUnsafeDownloadTrampoline), &ctx,
      UcAddressOf(&UcAddVoiceTrampoline), &ctx,
      UcAddressOf(&UcResolveRefTrampoline), &ctx,
      UcAddressOf(&UcDeriveTrampoline), nullptr,
      UcAddressOf(&UcLaunchUnsafeTrampoline), nullptr,
      UcAddressOf(&UcProgressTrampoline),
      const_cast<int*>(&request.progress_fd)));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "cannot prepare latest Roblox for unsafe launch";
    return result;
  }
  result.error = blob.value("error", std::string());
  result.payload_id = blob.value("payload_id", std::string());
  result.message = blob.value("message", std::string());
  return result;
}

struct TestLaunch {
  std::string problem;  // why a run did not pass
  bool failed = false;  // the build ran and failed, not just went untested
};

PayloadStoreResult PromoteCandidate(const UpdatePaths& paths,
                                    const UpdateRequest& request,
                                    const Candidate& candidate,
                                    PayloadStore* store, std::string* error,
                                    TestLaunch* test) {
  PromoteOpsCtx ctx{&request, store};
  const nlohmann::json input = {
      {"run_canary", request.run_canary},
      {"exact_supported", candidate.exact_supported},
      {"compatibility_manifest", paths.compatibility_manifest.string()},
      {"compatibility", candidate.compatibility.string()},
      {"profile", candidate.profile.string()},
      {"staged",
       {{"payload_id", candidate.staged.payload_id},
        {"payload_directory", candidate.staged.payload_directory.string()},
        {"version_name", candidate.staged.version_name}}},
      {"canary_options",
       {{"runtime_binary",
         paths.runtime_launcher.empty() ? paths.runtime_binary.string()
                                        : paths.runtime_launcher.string()},
        {"cache_root", paths.cache_root.string()},
        {"state_root", paths.state_root.string()},
        {"graphics_backend",
         static_cast<int>(request.canary_graphics_backend)}}},
  };
  const std::string contents = TakeUcString(melon_uc_promote_candidate(
      input.dump().c_str(), UcAddressOf(&UcCanaryTrampoline), &ctx,
      UcAddressOf(&UcPromoteTrampoline), &ctx,
      UcAddressOf(&UcProgressTrampoline),
      const_cast<int*>(&request.progress_fd)));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  PayloadStoreResult promoted;
  if (blob.is_discarded() || !blob.is_object()) {
    *error = "cannot promote payload";
    return promoted;
  }
  if (test != nullptr) {
    test->failed = blob.value("test_failed", false);
    test->problem = blob.value("test_problem", std::string());
  }
  if (blob.contains("promoted") && blob["promoted"].is_object()) {
    promoted = StoreResultFromJson(blob["promoted"]);
  }
  if (!promoted) *error = promoted.error;
  return promoted;
}

}  // namespace

std::optional<CatalogReference> ResolveReferenceProfile(
    const std::vector<CatalogReference>& references,
    const std::vector<SupportedPayloadProfile>& profiles,
    const std::filesystem::path& payloads) {
  // Selection logic lives in the Rust update-state crate.
  nlohmann::json references_json = nlohmann::json::array();
  for (const auto& reference : references) {
    references_json.push_back(
        {{"version_name", reference.profile.version_name},
         {"version_code", reference.profile.version_code},
         {"elf_build_id", reference.profile.elf_build_id},
         {"payload_id", reference.payload_id},
         {"sidecar", reference.sidecar}});
  }
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {{"references", std::move(references_json)},
                                {"profiles", std::move(profiles_json)},
                                {"payloads", payloads.string()}};
  const std::string contents =
      TakeUcString(melon_uc_resolve_reference(input.dump().c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return std::nullopt;
  const int index = blob.value("index", -1);
  if (index < 0 || static_cast<size_t>(index) >= references.size()) {
    return std::nullopt;
  }
  return references[static_cast<size_t>(index)];
}

std::vector<UpdateCandidatePlan> PlanUpdateCandidates(
    const std::vector<SupportedPayloadProfile>& profiles,
    const SupportedPayloadProfile& preferred, const ProviderVersion* latest,
    const PayloadStoreResult& current, const PayloadStoreResult& installed) {
  // Planning logic lives in the Rust update-state crate.
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {
      {"profiles", std::move(profiles_json)},
      {"preferred",
       {{"version_name", preferred.version_name},
        {"version_code", preferred.version_code},
        {"elf_build_id", preferred.elf_build_id}}},
      {"latest",
       latest == nullptr
           ? nlohmann::json::object()
           : nlohmann::json{{"present", true},
                            {"valid", static_cast<bool>(*latest)},
                            {"version_name", latest->version_name},
                            {"version_code", latest->version_code}}},
      {"current",
       {{"valid", static_cast<bool>(current)},
        {"version_code", current.version_code}}},
      {"installed",
       {{"valid", static_cast<bool>(installed)},
        {"version_name", installed.version_name},
        {"version_code", installed.version_code},
        {"has_host_abi_profile", !installed.host_abi_profile.empty()},
        {"has_compatibility_manifest",
         !installed.compatibility_manifest.empty()}}},
  };
  const std::string contents =
      TakeUcString(melon_uc_plan_candidates(input.dump().c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  std::vector<UpdateCandidatePlan> plans;
  if (blob.is_discarded() || !blob.is_object() ||
      !blob.contains("plans") || !blob["plans"].is_array()) {
    return plans;
  }
  for (const auto& item : blob["plans"]) {
    UpdateCandidatePlan plan;
    plan.identity.version_name = item.value("version_name", std::string());
    plan.identity.version_code = item.value("version_code", std::uint64_t{0});
    if (item.contains("exact_build_id") &&
        item["exact_build_id"].is_string()) {
      plan.identity.exact_build_id = item["exact_build_id"].get<std::string>();
    }
    plan.exact_supported = item.value("exact_supported", false);
    plan.reuse_installed = item.value("reuse_installed", false);
    plan.origin = item.value("origin", std::string());
    plans.push_back(std::move(plan));
  }
  return plans;
}

std::vector<std::string> NewNativeLibraries(
    const std::filesystem::path& reference_payload,
    const std::filesystem::path& candidate_payload, std::string* error) {
  const nlohmann::json input = {
      {"reference_payload", reference_payload.string()},
      {"candidate_payload", candidate_payload.string()},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  const auto blob = nlohmann::json::parse(
      TakeUcString(melon_uc_new_native_libraries(
          input.dump().c_str(), UcAddressOf(&UcListZipTrampoline), nullptr)),
      nullptr, false);
  std::vector<std::string> added;
  if (blob.is_discarded() || !blob.is_object()) {
    if (error != nullptr) *error = "cannot list payload APK entries";
    return added;
  }
  if (error != nullptr) *error = blob.value("error", std::string());
  const auto found = blob.find("added");
  if (found != blob.end() && found->is_array()) {
    for (const auto& item : *found) {
      if (item.is_string()) added.push_back(item.get<std::string>());
    }
  }
  return added;
}

bool LacksFmodBridge(const std::filesystem::path& compatibility_manifest) {
  std::ifstream input(compatibility_manifest);
  const std::string text((std::istreambuf_iterator<char>(input)),
                         std::istreambuf_iterator<char>());
  return melon_uc_lacks_fmod(text.c_str()) != 0;
}

bool NeedsRepair(const PayloadStoreResult& current) {
  const nlohmann::json input = {
      {"current", StoreResultJson(current)},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  return melon_uc_needs_repair(input.dump().c_str(),
                               UcAddressOf(&UcInspectTrampoline), nullptr,
                               UcAddressOf(&UcListZipTrampoline),
                               nullptr) != 0;
}

PayloadStoreResult AddMissingVoiceLibrary(
    const UpdatePaths& paths, const PayloadStoreResult& staged,
    const ExpectedPayloadIdentity& identity,
    const std::filesystem::path& workspace) {
  PayloadStore store(paths.data_root, paths.compatibility_manifest);
  const nlohmann::json input = {
      {"signing_trust_manifest", paths.signing_trust_manifest.string()},
      {"staged", StoreResultJson(staged)},
      {"identity",
       {{"version_name", identity.version_name},
        {"version_code", identity.version_code},
        {"exact_build_id", identity.exact_build_id.has_value()
                               ? nlohmann::json(*identity.exact_build_id)
                               : nullptr}}},
      {"workspace", workspace.string()},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  const auto blob = nlohmann::json::parse(
      TakeUcString(melon_uc_add_missing_voice(
          input.dump().c_str(), UcAddressOf(&UcInspectTrampoline), nullptr,
          UcAddressOf(&UcListZipTrampoline), nullptr,
          UcAddressOf(&UcPrepareTrampoline), nullptr,
          UcAddressOf(&UcStageTrampoline), &store)),
      nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return staged;
  return StoreResultFromJson(blob);
}

RuntimeLocation LocateRuntime(const std::filesystem::path& updater) {
  const std::string contents =
      TakeUcString(melon_uc_locate_runtime(updater.c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  RuntimeLocation location;
  if (blob.is_discarded() || !blob.is_object()) {
    location.launcher = updater.parent_path() / "melon";
    location.binary = location.launcher;
    return location;
  }
  location.launcher = blob.value("launcher", std::string());
  location.binary = blob.value("binary", std::string());
  return location;
}


struct RunOpsCtx {
  const UpdatePaths* paths;
  const UpdateRequest* request;
  const ApkProvider* provider;
  PayloadStore* store;
  const std::vector<SupportedPayloadProfile>* profiles;
};

extern "C" char* RuCheckLatestTrampoline(void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const ProviderVersion latest = ops.provider->CheckLatest();
  const nlohmann::json doc = {{"valid", static_cast<bool>(latest)},
                              {"error", latest.error},
                              {"version_name", latest.version_name},
                              {"version_code", latest.version_code}};
  return strdup(doc.dump().c_str());
}

extern "C" char* RuInspectCurrentTrampoline(void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  return strdup(StoreResultJson(ops.store->InspectCurrent()).dump().c_str());
}

extern "C" char* RuVerifyCurrentTrampoline(void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const std::filesystem::path digest_dir =
      ops.paths->cache_root.empty()
          ? std::filesystem::path()
          : ops.paths->cache_root / compat::kFileDigestRecordDirectory;
  return strdup(StoreResultJson(ops.store->VerifyCurrent(digest_dir))
                    .dump()
                    .c_str());
}

extern "C" char* RuRollbackTrampoline(void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  return strdup(StoreResultJson(ops.store->Rollback()).dump().c_str());
}

extern "C" char* RuFindStagedTrampoline(const char* identity_json, int exact,
                                        int verify, void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  const nlohmann::json input = {
      {"data_root", ops.paths->data_root.string()},
      {"cache_root", ops.paths->cache_root.string()},
      {"identity", parsed},
      {"exact_supported", exact != 0},
      {"verify", verify != 0},
      {"digest_dir", std::string(compat::kFileDigestRecordDirectory)}};
  return strdup(TakeUcString(melon_uc_find_staged(
                     input.dump().c_str(),
                     UcAddressOf(&UcInspectTrampoline), nullptr,
                     UcAddressOf(&UcVerifyPreparedTrampoline), nullptr))
                    .c_str());
}

extern "C" char* RuDownloadCandidateTrampoline(const char* identity_json,
                                               int exact_supported,
                                               const char* workspace,
                                               void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                            nullptr, false);
  const Candidate downloaded = DownloadCandidate(
      ops.provider, ops.store, IdentityFromJson(parsed), exact_supported != 0,
      *ops.paths, workspace != nullptr ? workspace : std::filesystem::path(),
      ops.request->progress_fd);
  return strdup(CandidateJson(downloaded).dump().c_str());
}

extern "C" char* RuAddVoiceTrampoline(const char* staged_json,
                                      const char* identity_json,
                                      const char* workspace, void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const nlohmann::json input = {
      {"signing_trust_manifest", ops.paths->signing_trust_manifest.string()},
      {"staged",
       nlohmann::json::parse(staged_json != nullptr ? staged_json : "",
                             nullptr, false)},
      {"identity",
       nlohmann::json::parse(identity_json != nullptr ? identity_json : "",
                             nullptr, false)},
      {"workspace", workspace != nullptr ? workspace : ""},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  return strdup(TakeUcString(melon_uc_add_missing_voice(
                     input.dump().c_str(),
                     UcAddressOf(&UcInspectTrampoline), nullptr,
                     UcAddressOf(&UcListZipTrampoline), nullptr,
                     UcAddressOf(&UcPrepareTrampoline), nullptr,
                     UcAddressOf(&UcStageTrampoline), ops.store))
                    .c_str());
}

extern "C" char* RuResolveRefTrampoline(const char* input_json, void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(input_json != nullptr ? input_json : "",
                            nullptr, false);
  PayloadStoreResult installed;
  std::filesystem::path workspace;
  if (parsed.is_object()) {
    workspace = parsed.value("workspace", std::string());
    if (parsed.contains("installed") && parsed["installed"].is_object() &&
        parsed["installed"].value("valid", false)) {
      installed = StoreResultFromJson(parsed["installed"]);
    }
  }
  const ReferenceProfile reference = ResolveReference(
      *ops.paths, installed, *ops.profiles, ops.provider, ops.store, workspace,
      ops.request->progress_fd);
  nlohmann::json manifests = nlohmann::json::array();
  for (const auto& manifest : reference.compatibility_manifests) {
    manifests.push_back(manifest.string());
  }
  const nlohmann::json doc = {{"error", reference.error},
                              {"library", reference.library.string()},
                              {"profile", reference.profile.string()},
                              {"compatibility_manifests", std::move(manifests)},
                              {"runtime_fallback_library",
                               reference.runtime_fallback_library.string()}};
  return strdup(doc.dump().c_str());
}

extern "C" char* RuPromoteCandidateTrampoline(const char* input_json,
                                              void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(input_json != nullptr ? input_json : "",
                            nullptr, false);
  Candidate candidate;
  std::string error;
  TestLaunch test;
  PayloadStoreResult promoted;
  if (parsed.is_object()) {
    candidate.staged =
        parsed.contains("staged") ? StoreResultFromJson(parsed["staged"])
                                  : PayloadStoreResult{};
    candidate.identity.version_name = candidate.staged.version_name;
    candidate.identity.version_code = candidate.staged.version_code;
    candidate.exact_supported = parsed.value("exact_supported", false);
    candidate.profile = parsed.value("profile", std::string());
    candidate.compatibility = parsed.value("compatibility", std::string());
    promoted = PromoteCandidate(*ops.paths, *ops.request, candidate,
                                ops.store, &error, &test);
  }
  const nlohmann::json doc = {{"error", error},
                              {"test_failed", test.failed},
                              {"test_problem", test.problem},
                              {"promoted", StoreResultJson(promoted)}};
  return strdup(doc.dump().c_str());
}

extern "C" char* RuNewNativeLibsTrampoline(const char* reference_dir,
                                           const char* candidate_dir,
                                           void* /*ctx*/) {
  const nlohmann::json input = {
      {"reference_payload", reference_dir != nullptr ? reference_dir : ""},
      {"candidate_payload", candidate_dir != nullptr ? candidate_dir : ""},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  return strdup(TakeUcString(melon_uc_new_native_libraries(
                     input.dump().c_str(),
                     UcAddressOf(&UcListZipTrampoline), nullptr))
                    .c_str());
}

extern "C" char* RuRuntimeIdTrampoline(const char* path, void* ctx);

extern "C" char* RuRejectionKeyTrampoline(const char* staged_json, int backend,
                                           void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(staged_json != nullptr ? staged_json : "",
                            nullptr, false);
  const nlohmann::json input = {
      {"data_root", ops.paths->data_root.string()},
      {"compatibility_manifest", ops.paths->compatibility_manifest.string()},
      {"runtime_binary", ops.paths->runtime_binary.string()},
      {"staged", parsed},
      {"backend", backend}};
  return strdup(TakeUcString(melon_uc_rejection_key(
                     input.dump().c_str(),
                     UcAddressOf(&RuRuntimeIdTrampoline), nullptr,
                     UcAddressOf(&UcHashTextTrampoline), nullptr,
                     UcAddressOf(&UcHashFileTrampoline), nullptr))
                    .c_str());
}

extern "C" char* RuRuntimeIdTrampoline(const char* path, void* /*ctx*/) {
  const compat::BuildIdResult runtime =
      compat::ReadElfBuildId(path != nullptr ? path : "");
  const nlohmann::json doc = {{"ok", static_cast<bool>(runtime)},
                              {"build_id", runtime.build_id}};
  return strdup(doc.dump().c_str());
}

extern "C" int RuNeedsRepairTrampoline(const char* current_json, void* /*ctx*/) {
  const nlohmann::json input = {
      {"current",
       nlohmann::json::parse(current_json != nullptr ? current_json : "",
                             nullptr, false)},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"guest_split_file", std::string(compat::kGuestSplitApkFile)}};
  return melon_uc_needs_repair(input.dump().c_str(),
                               UcAddressOf(&UcInspectTrampoline), nullptr,
                               UcAddressOf(&UcListZipTrampoline), nullptr);
}

extern "C" int RuLacksFmodTrampoline(const char* path, void* /*ctx*/) {
  return LacksFmodBridge(path != nullptr ? path : std::filesystem::path())
             ? 1
             : 0;
}

extern "C" char* RuGarbageTrampoline(const char* keep_json, void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(keep_json != nullptr ? keep_json : "",
                            nullptr, false);
  std::vector<std::string> keep;
  if (parsed.is_array()) {
    for (const auto& item : parsed) {
      if (item.is_string()) keep.push_back(item.get<std::string>());
    }
  }
  const PayloadGarbageResult collected = ops.store->CollectGarbage(keep);
  const nlohmann::json doc = {{"error", collected.error},
                              {"removed_count", collected.removed.size()},
                              {"freed_bytes",
                               static_cast<uint64_t>(collected.freed_bytes)}};
  return strdup(doc.dump().c_str());
}

extern "C" char* RuRefIdsTrampoline(void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : *ops.profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {
      {"compatibility_manifest", ops.paths->compatibility_manifest.string()},
      {"data_root", ops.paths->data_root.string()},
      {"profiles", std::move(profiles_json)},
      {"guest_abi", std::string(compat::kGuestAbi)}};
  return strdup(
      TakeUcString(melon_uc_reference_payload_ids(input.dump().c_str()))
          .c_str());
}

extern "C" void RuSaveStateTrampoline(const char* state_json, void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(state_json != nullptr ? state_json : "",
                            nullptr, false);
  if (parsed.is_object()) {
    (void)WriteStateFile(ops.paths->data_root / "update.json", parsed);
  }
}

extern "C" char* RuUnsafeLatestTrampoline(const char* installed_json,
                                          void* ctx) {
  auto& ops = *static_cast<RunOpsCtx*>(ctx);
  const auto parsed =
      nlohmann::json::parse(installed_json != nullptr ? installed_json : "",
                            nullptr, false);
  PayloadStoreResult installed;
  if (parsed.is_object() && parsed.value("valid", false)) {
    installed = StoreResultFromJson(parsed);
  }
  const UpdateResult unsafe = RunUnsafeLatest(
      *ops.paths, *ops.request, *ops.profiles, installed, ops.store,
      *ops.provider);
  const nlohmann::json doc = {{"error", unsafe.error},
                              {"payload_id", unsafe.payload_id},
                              {"message", unsafe.message}};
  return strdup(doc.dump().c_str());
}


UpdateResult RunUpdate(const UpdatePaths& paths, const UpdateRequest& request,
                       const ApkProvider* source) {
  UpdateResult result;
  StageTimer total_timer("total");
  UpdateLock update_lock(paths.data_root, &result.error);
  if (!update_lock) return result;
  RemoveStaleWorkspaces(paths.cache_root / "downloads/native-updater");

  auto state = ReadStateFile(paths.data_root / "update.json");
  PayloadStore store(paths.data_root, paths.compatibility_manifest,
                     paths.runtime_binary);
  const CompatibilityCatalogResult catalog =
      LoadCompatibilityCatalog(paths.compatibility_manifest);
  const ProviderChain providers = BuildProviderChain(paths);
  const ApkProvider& provider = source != nullptr ? *source : providers;
  RunOpsCtx ctx{&paths, &request, &provider, &store, &catalog.profiles};
  const RunOpsTable ops{
      UcAddressOf(&RuCheckLatestTrampoline), &ctx,
      UcAddressOf(&RuInspectCurrentTrampoline), &ctx,
      UcAddressOf(&RuVerifyCurrentTrampoline), &ctx,
      UcAddressOf(&RuRollbackTrampoline), &ctx,
      UcAddressOf(&RuFindStagedTrampoline), &ctx,
      UcAddressOf(&RuDownloadCandidateTrampoline), &ctx,
      UcAddressOf(&RuAddVoiceTrampoline), &ctx,
      UcAddressOf(&RuResolveRefTrampoline), &ctx,
      UcAddressOf(&UcDeriveTrampoline), nullptr,
      UcAddressOf(&RuPromoteCandidateTrampoline), &ctx,
      UcAddressOf(&RuNewNativeLibsTrampoline), nullptr,
      UcAddressOf(&RuRejectionKeyTrampoline), &ctx,
      UcAddressOf(&RuRuntimeIdTrampoline), nullptr,
      UcAddressOf(&RuNeedsRepairTrampoline), nullptr,
      UcAddressOf(&RuLacksFmodTrampoline), nullptr,
      UcAddressOf(&RuGarbageTrampoline), &ctx,
      UcAddressOf(&RuRefIdsTrampoline), &ctx,
      UcAddressOf(&RuSaveStateTrampoline), &ctx,
      UcAddressOf(&RuUnsafeLatestTrampoline), &ctx,
      UcAddressOf(&UcProgressTrampoline),
      const_cast<int*>(&request.progress_fd),
  };
  nlohmann::json profiles_json = nlohmann::json::array();
  for (const auto& profile : catalog.profiles) {
    profiles_json.push_back({{"version_name", profile.version_name},
                             {"version_code", profile.version_code},
                             {"elf_build_id", profile.elf_build_id}});
  }
  const nlohmann::json input = {
      {"data_root", paths.data_root.string()},
      {"cache_root", paths.cache_root.string()},
      {"state_root", paths.state_root.string()},
      {"config_file", paths.config_file.string()},
      {"compatibility_manifest", paths.compatibility_manifest.string()},
      {"runtime_binary", paths.runtime_binary.string()},
      {"runtime_launcher", paths.runtime_launcher.string()},
      {"guest_abi", std::string(compat::kGuestAbi)},
      {"startup_preflight", request.startup_preflight},
      {"install_waiting", request.install_waiting},
      {"check_latest", request.check_latest},
      {"run_canary", request.run_canary},
      {"download_only", request.download_only},
      {"force_run_latest", request.force_run_latest},
      {"canary_graphics_backend",
       static_cast<int>(request.canary_graphics_backend)},
      {"canary_backend_name",
       std::string(CanaryGraphicsBackendName(request.canary_graphics_backend))},
      {"state", state.is_object() ? state : nlohmann::json::object()},
      {"profiles", std::move(profiles_json)},
  };
  const std::string contents =
      TakeUcString(melon_uc_run_update(input.dump().c_str(), &ops));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "no Roblox payload could be installed";
    return result;
  }
  result.changed = blob.value("changed", false);
  result.stale = blob.value("stale", false);
  result.outdated = blob.value("outdated", false);
  result.payload_id = blob.value("payload_id", std::string());
  result.message = blob.value("message", std::string());
  result.error = blob.value("error", std::string());
  if (blob.contains("warnings") && blob["warnings"].is_array()) {
    for (const auto& warning : blob["warnings"]) {
      if (warning.is_string()) {
        result.warnings.push_back(warning.get<std::string>());
      }
    }
  }
  return result;
}

}  // namespace melon::update
