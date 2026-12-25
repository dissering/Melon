// SPDX-License-Identifier: Apache-2.0

// The readiness canary (log validation, isolated launch, timeout and
// teardown-crash handling) lives in the Rust readiness-canary crate
// (crates/readiness-canary); this file is the thin C++ wrapper behind
// the unchanged header API. A caller-supplied spawn hook is forwarded
// through a trampoline with posix_spawn semantics preserved.
#include "update/readiness_canary.h"

#include <spawn.h>
#include <unistd.h>

#include <string>
#include <vector>

#include <nlohmann/json.hpp>

extern "C" {
const char* melon_rc_name(int backend);
int melon_rc_parse_backend(const char* name, int* out);
char* melon_rc_validate_log(int backend, const unsigned char* log,
                            size_t log_len, int teardown);
char* melon_rc_run(const char* input_json, size_t spawn_addr,
                   void* spawn_ctx);
void melon_rc_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeRcString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_rc_free_string(text);
  return result;
}

extern "C" char* RcSpawnTrampoline(const char* input_json, void* ctx) {
  const auto& spawn = *static_cast<const CanarySpawn*>(ctx);
  const auto parsed =
      nlohmann::json::parse(input_json != nullptr ? input_json : "",
                            nullptr, false);
  std::string binary;
  int log_fd = -1;
  std::vector<std::string> args;
  std::vector<std::vector<char>> env_storage;
  if (parsed.is_object()) {
    binary = parsed.value("binary", std::string());
    log_fd = parsed.value("log_fd", -1);
    if (parsed.contains("args") && parsed["args"].is_array()) {
      for (const auto& arg : parsed["args"]) {
        if (arg.is_string()) args.push_back(arg.get<std::string>());
      }
    }
    if (parsed.contains("env") && parsed["env"].is_array()) {
      for (const auto& pair : parsed["env"]) {
        if (pair.is_array() && pair.size() == 2 && pair[0].is_string() &&
            pair[1].is_string()) {
          env_storage.push_back(std::vector<char>(
              pair[0].get<std::string>().begin(),
              pair[0].get<std::string>().end()));
          env_storage.back().push_back('=');
          const std::string value = pair[1].get<std::string>();
          env_storage.back().insert(env_storage.back().end(), value.begin(),
                                     value.end());
          env_storage.back().push_back('\0');
        }
      }
    }
  }
  std::vector<char*> argv;
  argv.push_back(const_cast<char*>(binary.c_str()));
  for (std::string& arg : args) {
    argv.push_back(const_cast<char*>(arg.c_str()));
  }
  argv.push_back(nullptr);
  std::vector<char*> envp;
  for (auto& entry : env_storage) {
    envp.push_back(entry.data());
  }
  envp.push_back(nullptr);
  posix_spawn_file_actions_t actions;
  int spawn_status = posix_spawn_file_actions_init(&actions);
  if (spawn_status == 0) {
    spawn_status =
        posix_spawn_file_actions_adddup2(&actions, log_fd, STDOUT_FILENO);
  }
  if (spawn_status == 0) {
    spawn_status =
        posix_spawn_file_actions_adddup2(&actions, log_fd, STDERR_FILENO);
  }
  pid_t child = -1;
  if (spawn_status == 0) {
    spawn_status = spawn(&child, binary.c_str(), &actions, nullptr,
                         argv.data(), envp.data());
  }
  posix_spawn_file_actions_destroy(&actions);
  const nlohmann::json doc = {{"spawn_error", spawn_status},
                              {"pid", static_cast<int>(child)}};
  return strdup(doc.dump().c_str());
}

size_t SpawnAddress() {
  size_t address = 0;
  auto function = &RcSpawnTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

}  // namespace

std::string_view CanaryGraphicsBackendName(CanaryGraphicsBackend backend) {
  return melon_rc_name(static_cast<int>(backend));
}

bool ParseCanaryGraphicsBackend(std::string_view name,
                                CanaryGraphicsBackend* backend) {
  if (backend == nullptr) return false;
  int parsed = 0;
  if (melon_rc_parse_backend(std::string(name).c_str(), &parsed) == 0) {
    return false;
  }
  *backend = static_cast<CanaryGraphicsBackend>(parsed);
  return true;
}

bool ValidateReadinessLog(CanaryGraphicsBackend backend, std::string_view log,
                          std::string* error) {
  const std::string message = TakeRcString(melon_rc_validate_log(
      static_cast<int>(backend),
      reinterpret_cast<const unsigned char*>(log.data()), log.size(), 0));
  if (message.empty()) return true;
  if (error != nullptr) *error = message;
  return false;
}

bool ValidateTeardownCrashLog(CanaryGraphicsBackend backend,
                              std::string_view log, std::string* error) {
  const std::string message = TakeRcString(melon_rc_validate_log(
      static_cast<int>(backend),
      reinterpret_cast<const unsigned char*>(log.data()), log.size(), 1));
  if (message.empty()) return true;
  if (error != nullptr) *error = message;
  return false;
}

CanaryResult RunReadinessCanary(const CanaryOptions& options) {
  const nlohmann::json input = {
      {"runtime_binary", options.runtime_binary.string()},
      {"payload_directory", options.payload_directory.string()},
      {"compatibility_manifest", options.compatibility_manifest.string()},
      {"host_abi_profile", options.host_abi_profile.string()},
      {"cache_root", options.cache_root.string()},
      {"state_root", options.state_root.string()},
      {"graphics_backend", static_cast<int>(options.graphics_backend)},
      {"timeout_seconds", options.timeout_seconds},
  };
  CanaryResult result;
  const std::string contents = TakeRcString(melon_rc_run(
      input.dump().c_str(), options.spawn ? SpawnAddress() : 0,
      options.spawn ? const_cast<CanarySpawn*>(&options.spawn) : nullptr));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "canary runtime is not an executable regular file";
    return result;
  }
  result.log_path = blob.value("log_path", std::string());
  result.exit_code = blob.value("exit_code", -1);
  result.spawn_error = blob.value("spawn_error", 0);
  result.teardown_crash = blob.value("teardown_crash", false);
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
