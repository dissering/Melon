// Modified by vii. See README credits.
// SPDX-License-Identifier: Apache-2.0

// The performance policy (parsing, core detection, client-settings
// merges) lives in the Rust performance-policy crate
// (crates/performance-policy); this file is the thin C++ wrapper behind
// the unchanged header API. MergeRuntimeClientSettingsOverrides still
// orchestrates the chain here because the HTTP/texture/crash merges
// remain C++.
#include "runtime/performance_policy.h"

#include <cstdint>
#include <string>
#include <vector>

#include "runtime/crash_report_policy.h"
#include "runtime/http_client_policy.h"
#include "runtime/texture_memory_policy.h"

extern "C" {
int melon_perf_parse_physics(const char* value, int* out_mode);
const char* melon_perf_physics_name(int mode);
int melon_perf_throughput_count(int available);
void melon_perf_parse(const char* multithreaded_rendering,
                      const char* memory_limit_mb, const char* game_mode,
                      const char* physics_worker_mode, int* out_mt,
                      int* out_cores, uint64_t* out_mem_mb, int* out_mem_valid,
                      int* out_gamemode, int* out_gamemode_valid,
                      int* out_physics, int* out_physics_valid);
int melon_perf_detect_cores();
int melon_perf_merge_performance(int mt, int cores, uint64_t mem, int mem_valid,
                                 int gm, int gm_valid, int phys,
                                 int phys_valid, const char* base_json,
                                 char** out_json, char** err_out,
                                 char** kept_out);
int melon_perf_merge_audio_menu(const char* base_json, char** out_json,
                                char** err_out);
int melon_perf_merge_vr(int enabled, const char* base_json, char** out_json,
                        char** err_out);
int melon_perf_merge_audio_capture(int microphone_enabled,
                                   const char* base_json, char** out_json,
                                   char** err_out);
void melon_perf_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

PhysicsWorkerMode PhysicsFromInt(int mode) {
  switch (mode) {
    case 1:
      return PhysicsWorkerMode::kLatency;
    case 2:
      return PhysicsWorkerMode::kThroughput;
    default:
      return PhysicsWorkerMode::kAuto;
  }
}

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_perf_free_string(text);
  return result;
}

bool TakeError(char* error_message, std::string* error) {
  if (error_message == nullptr) return false;
  if (error != nullptr) *error = error_message;
  melon_perf_free_string(error_message);
  return true;
}

}  // namespace

bool ParsePhysicsWorkerMode(std::string_view value, PhysicsWorkerMode* mode) {
  if (mode == nullptr) {
    return false;
  }
  const std::string text(value);
  int parsed = 0;
  if (melon_perf_parse_physics(text.c_str(), &parsed) == 0) {
    return false;
  }
  *mode = PhysicsFromInt(parsed);
  return true;
}

std::string_view PhysicsWorkerModeName(PhysicsWorkerMode mode) {
  return melon_perf_physics_name(static_cast<int>(mode));
}

int CalculateThroughputWorkerCount(int available_physical_cores) {
  return melon_perf_throughput_count(available_physical_cores);
}

PerformancePolicy ParsePerformancePolicy(
    std::string_view multithreaded_rendering, std::string_view memory_limit_mb,
    std::string_view game_mode, std::string_view physics_worker_mode) {
  PerformancePolicy policy;
  const std::string mt_string(multithreaded_rendering);
  const std::string mem_string(memory_limit_mb);
  const std::string gm_string(game_mode);
  const std::string phys_string(physics_worker_mode);
  int mt = 0;
  int cores = 0;
  uint64_t mem = 0;
  int mem_valid = 0;
  int gm = 0;
  int gm_valid = 0;
  int phys = 0;
  int phys_valid = 0;
  melon_perf_parse(mt_string.c_str(), mem_string.c_str(), gm_string.c_str(),
                   phys_string.c_str(), &mt, &cores, &mem, &mem_valid, &gm,
                   &gm_valid, &phys, &phys_valid);
  policy.multithreaded_rendering = mt != 0;
  policy.physical_core_count = cores;
  policy.memory_limit_mb = mem;
  policy.memory_limit_valid = mem_valid != 0;
  policy.game_mode = static_cast<GameModePolicy>(gm);
  policy.game_mode_valid = gm_valid != 0;
  policy.physics_worker_mode = PhysicsFromInt(phys);
  policy.physics_worker_mode_valid = phys_valid != 0;
  return policy;
}

int DetectAvailablePhysicalCoreCount() {
  return melon_perf_detect_cores();
}

bool MergePerformanceClientSettingsOverrides(
    const PerformancePolicy& policy, std::string_view base_json,
    std::string* merged_json, std::string* error,
    std::vector<std::string>* kept_overrides) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "performance client-settings output is required";
    }
    return false;
  }
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  char* kept = nullptr;
  const int ok = melon_perf_merge_performance(
      policy.multithreaded_rendering ? 1 : 0, policy.physical_core_count,
      policy.memory_limit_mb, policy.memory_limit_valid ? 1 : 0,
      static_cast<int>(policy.game_mode), policy.game_mode_valid ? 1 : 0,
      static_cast<int>(policy.physics_worker_mode),
      policy.physics_worker_mode_valid ? 1 : 0, base.c_str(), &out,
      &error_message, &kept);
  if (ok == 0) {
    melon_perf_free_string(out);
    melon_perf_free_string(kept);
    TakeError(error_message, error);
    return false;
  }
  *merged_json = TakeString(out);
  if (kept_overrides != nullptr) {
    const std::string joined = TakeString(kept);
    size_t at = 0;
    while (at < joined.size()) {
      const size_t newline = joined.find('\n', at);
      const std::string name = joined.substr(
          at, newline == std::string::npos ? std::string::npos : newline - at);
      if (!name.empty()) kept_overrides->push_back(name);
      if (newline == std::string::npos) break;
      at = newline + 1;
    }
  } else {
    melon_perf_free_string(kept);
  }
  return true;
}

bool MergeRuntimeClientSettingsOverrides(
    const FrameRatePolicy& frame_rate, const PerformancePolicy& performance,
    std::string_view base_json, std::string* merged_json, std::string* error,
    std::vector<std::string>* kept_overrides) {
  std::string frame_rate_overrides;
  if (!MergeFrameRateClientSettingsOverrides(frame_rate, base_json,
                                             &frame_rate_overrides, error)) {
    return false;
  }
  std::string performance_overrides;
  if (!MergePerformanceClientSettingsOverrides(
          performance, frame_rate_overrides, &performance_overrides, error,
          kept_overrides)) {
    return false;
  }
  std::string http_client_overrides;
  if (!MergeHttpClientSettingsOverrides(performance_overrides,
                                        &http_client_overrides, error)) {
    return false;
  }
  std::string texture_memory_overrides;
  if (!MergeTextureMemoryClientSettingsOverrides(
          CalculateTextureMemoryBudgetBytes(DetectHostMemoryBytes()),
          http_client_overrides, &texture_memory_overrides, error)) {
    return false;
  }
  return MergeCrashReportClientSettingsOverrides(texture_memory_overrides,
                                                merged_json, error);
}

bool MergeAudioDeviceMenuClientSettingsOverrides(std::string_view base_json,
                                                 std::string* merged_json,
                                                 std::string* error) {
  if (merged_json == nullptr) return false;
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  if (melon_perf_merge_audio_menu(base.c_str(), &out, &error_message) == 0) {
    melon_perf_free_string(out);
    TakeError(error_message, error);
    return false;
  }
  *merged_json = TakeString(out);
  return true;
}

bool MergeVrClientSettingsOverrides(bool enabled, std::string_view base_json,
                                    std::string* merged_json,
                                    std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "VR client-settings output is required";
    }
    return false;
  }
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  if (melon_perf_merge_vr(enabled ? 1 : 0, base.c_str(), &out,
                          &error_message) == 0) {
    melon_perf_free_string(out);
    TakeError(error_message, error);
    return false;
  }
  *merged_json = TakeString(out);
  return true;
}

bool MergeAudioCaptureClientSettingsOverrides(bool microphone_enabled,
                                              std::string_view base_json,
                                              std::string* merged_json,
                                              std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "audio capture client-settings output is required";
    }
    return false;
  }
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  if (melon_perf_merge_audio_capture(microphone_enabled ? 1 : 0, base.c_str(),
                                     &out, &error_message) == 0) {
    melon_perf_free_string(out);
    TakeError(error_message, error);
    return false;
  }
  *merged_json = TakeString(out);
  return true;
}

}  // namespace runtime
}  // namespace melon
