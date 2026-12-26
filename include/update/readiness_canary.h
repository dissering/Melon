#ifndef MELON_UPDATE_READINESS_CANARY_H_
#define MELON_UPDATE_READINESS_CANARY_H_

#include <spawn.h>

#include <filesystem>
#include <functional>
#include <string>
#include <string_view>

namespace melon::update {

enum class CanaryGraphicsBackend {
  kDirectVulkan,
  kOpenGlEs,
  kSystemEgl,
  kAngleVulkan,
  kAngleSwiftShader,
};

std::string_view CanaryGraphicsBackendName(CanaryGraphicsBackend backend);

bool ParseCanaryGraphicsBackend(std::string_view name,
                                CanaryGraphicsBackend* backend);

using CanarySpawn =
    std::function<int(pid_t*, const char*, const posix_spawn_file_actions_t*,
                      const posix_spawnattr_t*, char* const[], char* const[])>;

struct CanaryOptions {
  std::filesystem::path runtime_binary;
  std::filesystem::path payload_directory;
  std::filesystem::path compatibility_manifest;
  std::filesystem::path host_abi_profile;
  std::filesystem::path cache_root;
  std::filesystem::path state_root;
  CanaryGraphicsBackend graphics_backend = CanaryGraphicsBackend::kDirectVulkan;
  int timeout_seconds = 150;
  CanarySpawn spawn;

  bool probation_candidate() const { return !host_abi_profile.empty(); }
};

struct CanaryResult {
  std::filesystem::path log_path;
  int exit_code = -1;
  int spawn_error = 0;
  bool teardown_crash = false;
  std::string error;

  explicit operator bool() const {
    return error.empty() && !log_path.empty() &&
           (exit_code == 0 || teardown_crash);
  }
};

CanaryResult RunReadinessCanary(const CanaryOptions& options);

bool ValidateReadinessLog(CanaryGraphicsBackend backend, std::string_view log,
                          std::string* error);

bool ValidateTeardownCrashLog(CanaryGraphicsBackend backend,
                              std::string_view log, std::string* error);

}

#endif
