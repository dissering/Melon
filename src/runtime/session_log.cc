// SPDX-License-Identifier: Apache-2.0

// Session logging (forked tee process mirroring stdout/stderr to a
// private session file, build/hardware header, latest-log reading)
// lives in the Rust session-log crate (crates/session-log); this file
// is the thin C++ wrapper behind the unchanged header API. The
// wrapper flushes stdio around the fork and sets the stdout buffer
// mode after activation, mirroring the original C++ sequencing.
#include "runtime/session_log.h"

#include <cstdio>
#include <iostream>
#include <string>

#include <nlohmann/json.hpp>

#ifndef MELON_PROJECT_VERSION
#define MELON_PROJECT_VERSION "unknown"
#endif
#ifndef MELON_BUILD_REVISION
#define MELON_BUILD_REVISION "unknown"
#endif
#ifndef MELON_BUILD_GIT_COMMIT
#define MELON_BUILD_GIT_COMMIT "unknown"
#endif
#ifndef MELON_BUILD_GIT_DIRTY
#define MELON_BUILD_GIT_DIRTY "unknown"
#endif
#ifndef MELON_BUILD_TYPE
#define MELON_BUILD_TYPE "unknown"
#endif
#ifndef MELON_BUILD_COMPILER_ID
#define MELON_BUILD_COMPILER_ID "unknown"
#endif
#ifndef MELON_BUILD_COMPILER_VERSION
#define MELON_BUILD_COMPILER_VERSION "unknown"
#endif
#ifndef MELON_BUILD_TARGET_SYSTEM
#define MELON_BUILD_TARGET_SYSTEM "unknown"
#endif
#ifndef MELON_BUILD_TARGET_PROCESSOR
#define MELON_BUILD_TARGET_PROCESSOR "unknown"
#endif

extern "C" {
void* melon_slog_create();
char* melon_slog_start(void* handle, const char* input_json);
void melon_slog_stop(void* handle);
void melon_slog_destroy(void* handle);
char* melon_slog_header(void* handle, const char* input_json);
char* melon_slog_format_build_version(const char* build_json);
char* melon_slog_read_latest(const char* logs_root);
void melon_slog_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

std::string TakeSlogString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_slog_free_string(text);
  return result;
}

nlohmann::json SlogBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

bool SlogEnabled(const Environment& environment, const char* name) {
  const auto value = environment.Get(name);
  return value.has_value() && !value->empty() && *value != "0";
}

nlohmann::json EnvSnapshot(const Environment& environment) {
  nlohmann::json env = nlohmann::json::object();
  for (const char* name : {"MELON_DISABLE_SESSION_LOG",
                           "MELON_ISOLATED_CANARY", "FLATPAK_ID", "APPIMAGE",
                           "APPDIR", "WAYLAND_DISPLAY", "DISPLAY"}) {
    const auto value = environment.Get(name);
    if (value.has_value()) env[name] = *value;
  }
  return env;
}

nlohmann::json BuildToJson(const SessionBuildInformation& build) {
  return {{"version", build.version},
          {"revision", build.revision},
          {"git_commit", build.git_commit},
          {"git_dirty", build.git_dirty},
          {"build_type", build.build_type},
          {"compiler", build.compiler},
          {"target", build.target}};
}

}  // namespace

SessionBuildInformation CurrentSessionBuildInformation() {
  SessionBuildInformation information;
  information.version = MELON_PROJECT_VERSION;
  information.revision = MELON_BUILD_REVISION;
  information.git_commit = MELON_BUILD_GIT_COMMIT;
  information.git_dirty = MELON_BUILD_GIT_DIRTY;
  information.build_type = MELON_BUILD_TYPE;
  information.compiler = std::string(MELON_BUILD_COMPILER_ID) + " " +
                         MELON_BUILD_COMPILER_VERSION;
  information.target = std::string(MELON_BUILD_TARGET_SYSTEM) + "/" +
                       MELON_BUILD_TARGET_PROCESSOR;
  return information;
}

std::string FormatBuildVersion(const SessionBuildInformation& build) {
  return TakeSlogString(
      melon_slog_format_build_version(BuildToJson(build).dump().c_str()));
}

SessionLog::~SessionLog() {
  Stop();
  melon_slog_destroy(handle_);
}

SessionLog::SessionLog(SessionLog&& other) noexcept {
  *this = std::move(other);
}

SessionLog& SessionLog::operator=(SessionLog&& other) noexcept {
  if (this == &other) return *this;
  Stop();
  melon_slog_destroy(handle_);
  attempted_ = other.attempted_;
  active_ = other.active_;
  original_stdout_ = other.original_stdout_;
  original_stderr_ = other.original_stderr_;
  logger_process_ = other.logger_process_;
  started_at_ = other.started_at_;
  path_ = std::move(other.path_);
  latest_path_ = std::move(other.latest_path_);
  error_ = std::move(other.error_);
  warning_ = std::move(other.warning_);
  handle_ = other.handle_;
  other.attempted_ = false;
  other.active_ = false;
  other.original_stdout_ = -1;
  other.original_stderr_ = -1;
  other.logger_process_ = -1;
  other.handle_ = nullptr;
  return *this;
}

SessionLog SessionLog::Start(const Environment& environment,
                             const RuntimePaths& paths,
                             std::chrono::system_clock::time_point started_at) {
  SessionLog result;
  result.started_at_ = started_at;
  if (SlogEnabled(environment, "MELON_DISABLE_SESSION_LOG") ||
      SlogEnabled(environment, "MELON_ISOLATED_CANARY")) {
    return result;
  }
  std::cout.flush();
  std::cerr.flush();
  (void)std::fflush(nullptr);

  if (result.handle_ == nullptr) result.handle_ = melon_slog_create();
  const nlohmann::json input = {
      {"env", EnvSnapshot(environment)},
      {"logs_root", paths.logs_root().string()},
      {"started_at_secs",
       std::chrono::duration_cast<std::chrono::seconds>(
           started_at.time_since_epoch())
           .count()}};
  const auto blob =
      SlogBlob(TakeSlogString(melon_slog_start(result.handle_,
                                               input.dump().c_str())));
  result.attempted_ = blob.value("attempted", false);
  result.active_ = blob.value("active", false);
  result.path_ = blob.value("path", std::string());
  result.latest_path_ = blob.value("latest_path", std::string());
  result.error_ = blob.value("error", std::string());
  result.warning_ = blob.value("warning", std::string());
  result.original_stdout_ = blob.value("original_stdout", -1);
  result.original_stderr_ = blob.value("original_stderr", -1);
  result.logger_process_ = blob.value("logger_pid", -1);
  if (result.active_) {
    (void)setvbuf(stdout, nullptr, _IOLBF, BUFSIZ);
  }
  return result;
}

std::string SessionLog::Header(const Environment& environment,
                               const RuntimePaths& paths,
                               std::string_view graphics_backend) const {
  if (handle_ == nullptr) return {};
  const nlohmann::json input = {
      {"env", EnvSnapshot(environment)},
      {"home", paths.home().string()},
      {"config_file", paths.config_file().string()},
      {"graphics_backend", std::string(graphics_backend)},
      {"build", BuildToJson(CurrentSessionBuildInformation())}};
  return TakeSlogString(
      melon_slog_header(handle_, input.dump().c_str()));
}

void SessionLog::Stop() {
  if (!active_) return;
  std::cout.flush();
  std::cerr.flush();
  (void)std::fflush(nullptr);
  melon_slog_stop(handle_);
  original_stdout_ = -1;
  original_stderr_ = -1;
  logger_process_ = -1;
  active_ = false;
}

bool ReadLatestSessionLog(const std::filesystem::path& logs_root,
                          std::string* text, std::string* error) {
  const auto blob = SlogBlob(
      TakeSlogString(melon_slog_read_latest(logs_root.string().c_str())));
  if (blob.value("ok", false)) {
    if (text != nullptr) *text = blob.value("text", std::string());
    return true;
  }
  if (error != nullptr) *error = blob.value("error", std::string());
  return false;
}

}  // namespace runtime
}  // namespace melon
