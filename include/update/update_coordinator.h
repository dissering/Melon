#ifndef MELON_UPDATE_UPDATE_COORDINATOR_H_
#define MELON_UPDATE_UPDATE_COORDINATOR_H_

#include <filesystem>
#include <optional>
#include <string>
#include <vector>

#include "update/apk_bundle.h"
#include "update/apk_provider.h"
#include "update/compatibility_catalog.h"
#include "update/payload_store.h"
#include "update/readiness_canary.h"

namespace melon::update {

struct UpdatePaths {
  std::filesystem::path config_file;
  std::filesystem::path data_root;
  std::filesystem::path cache_root;
  std::filesystem::path state_root;
  std::filesystem::path compatibility_manifest;
  std::filesystem::path signing_trust_manifest;
  std::filesystem::path runtime_binary;
  std::filesystem::path runtime_launcher;
};

struct UpdateRequest {
  bool startup_preflight = false;
  bool install_waiting = false;
  bool check_latest = true;
  bool run_canary = true;
  bool download_only = false;
  bool force_run_latest = false;
  std::string target_version_name;
  std::uint64_t target_version_code = 0;
  CanaryGraphicsBackend canary_graphics_backend =
      CanaryGraphicsBackend::kDirectVulkan;
  int progress_fd = -1;
  CanarySpawn canary_spawn;
};

struct UpdateResult {
  bool changed = false;
  bool stale = false;
  bool outdated = false;
  std::string payload_id;
  std::string message;
  std::vector<std::string> warnings;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

struct UpdateCandidatePlan {
  ExpectedPayloadIdentity identity;
  bool exact_supported = false;
  bool reuse_installed = false;
  std::string origin;
};

std::optional<CatalogReference> ResolveReferenceProfile(
    const std::vector<CatalogReference>& references,
    const std::vector<SupportedPayloadProfile>& profiles,
    const std::filesystem::path& payloads = {});

std::vector<UpdateCandidatePlan> PlanUpdateCandidates(
    const std::vector<SupportedPayloadProfile>& profiles,
    const SupportedPayloadProfile& preferred, const ProviderVersion* latest,
    const PayloadStoreResult& current, const PayloadStoreResult& installed);

std::vector<std::string> NewNativeLibraries(
    const std::filesystem::path& reference_payload,
    const std::filesystem::path& candidate_payload, std::string* error);

bool LacksFmodBridge(const std::filesystem::path& compatibility_manifest);

bool NeedsRepair(const PayloadStoreResult& current);

PayloadStoreResult AddMissingVoiceLibrary(
    const UpdatePaths& paths, const PayloadStoreResult& staged,
    const ExpectedPayloadIdentity& identity,
    const std::filesystem::path& workspace);

struct RuntimeLocation {
  std::filesystem::path launcher;
  std::filesystem::path binary;
};
RuntimeLocation LocateRuntime(const std::filesystem::path& updater);

UpdateResult RunUpdate(const UpdatePaths& paths, const UpdateRequest& request,
                       const ApkProvider* source = nullptr);

}

#endif
