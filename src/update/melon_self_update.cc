// SPDX-License-Identifier: Apache-2.0

// Melon self-update (release check, signed-download verification, and
// installation) lives in the Rust melon-self-update crate
// (crates/melon-self-update); this file is the thin C++ wrapper behind
// the unchanged header API. HTTP transfers, release parsing, Ed25519
// verification, and state files are forwarded through one op-dispatch
// trampoline to the existing Rust-backed C++ implementations.
#include "update/melon_self_update.h"

#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cerrno>
#include <cstring>
#include <ctime>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

#include "update/file_lock.h"
#include "update/melon_release.h"
#include "update/state_file.h"

extern char** environ;

extern "C" {
char* melon_msu_check(const char* input_json, size_t op_addr, void* op_ctx);
char* melon_msu_cleanup(const char* input_json, size_t op_addr, void* op_ctx);
char* melon_msu_install(const char* input_json, size_t op_addr, void* op_ctx);
void melon_msu_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeMsuString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_msu_free_string(text);
  return result;
}

nlohmann::json MsuBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

template <typename Function>
size_t MsuAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

std::string Base64Decode(const std::string& text) {
  static const std::string kTable =
      "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  std::string out;
  auto value_of = [&kTable](char c) -> int {
    const auto pos = kTable.find(c);
    return pos == std::string::npos ? 0 : static_cast<int>(pos);
  };
  for (size_t i = 0; i + 4 <= text.size(); i += 4) {
    const int padding = (text[i + 3] == '=') + (text[i + 2] == '=');
    const unsigned merged =
        (static_cast<unsigned>(value_of(text[i])) << 18U) |
        (static_cast<unsigned>(value_of(text[i + 1])) << 12U) |
        (static_cast<unsigned>(value_of(text[i + 2])) << 6U) |
        static_cast<unsigned>(value_of(text[i + 3]));
    out.push_back(static_cast<char>(merged >> 16U));
    if (padding < 2) out.push_back(static_cast<char>(merged >> 8U));
    if (padding < 1) out.push_back(static_cast<char>(merged));
  }
  return out;
}

std::string Base64Encode(const std::string& data) {
  static const char kTable[] =
      "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  std::string out;
  for (size_t i = 0; i < data.size(); i += 3) {
    const unsigned remaining = static_cast<unsigned>(data.size() - i);
    const unsigned b0 = static_cast<unsigned char>(data[i]);
    const unsigned b1 =
        remaining > 1 ? static_cast<unsigned char>(data[i + 1]) : 0;
    const unsigned b2 =
        remaining > 2 ? static_cast<unsigned char>(data[i + 2]) : 0;
    out.push_back(kTable[b0 >> 2U]);
    out.push_back(kTable[((b0 & 3U) << 4U) | (b1 >> 4U)]);
    out.push_back(remaining > 1 ? kTable[((b1 & 0xfU) << 2U) | (b2 >> 6U)]
                                : '=');
    out.push_back(remaining > 2 ? kTable[b2 & 0x3fU] : '=');
  }
  return out;
}

nlohmann::json RequestToJson(const HttpTransferRequest& request) {
  return {{"url", request.url},
          {"headers", request.headers},
          {"allowed_hosts", request.allowed_hosts},
          {"ca_bundle", request.ca_bundle.string()},
          {"maximum_bytes", request.maximum_bytes},
          {"connect_timeout_ms", request.connect_timeout_ms},
          {"transfer_timeout_ms", request.transfer_timeout_ms},
          {"low_speed_bytes_per_second", request.low_speed_bytes_per_second},
          {"low_speed_seconds", request.low_speed_seconds},
          {"maximum_attempts", request.maximum_attempts},
          {"retry_delay_ms", request.retry_delay_ms},
          {"maximum_redirects", request.maximum_redirects},
          {"progress_label", request.progress_label}};
}

HttpTransferRequest RequestFromJson(const nlohmann::json& blob) {
  HttpTransferRequest request;
  if (!blob.is_object()) return request;
  request.url = blob.value("url", std::string());
  request.ca_bundle = blob.value("ca_bundle", std::string());
  request.maximum_bytes = blob.value("maximum_bytes", std::size_t{0});
  request.connect_timeout_ms = blob.value("connect_timeout_ms", 10000L);
  request.transfer_timeout_ms = blob.value("transfer_timeout_ms", 120000L);
  request.low_speed_bytes_per_second =
      blob.value("low_speed_bytes_per_second", 1024L);
  request.low_speed_seconds = blob.value("low_speed_seconds", 60L);
  request.maximum_attempts = blob.value("maximum_attempts", 3);
  request.retry_delay_ms = blob.value("retry_delay_ms", 2000L);
  request.maximum_redirects = blob.value("maximum_redirects", 5);
  request.progress_label = blob.value("progress_label", std::string("Roblox"));
  const auto strings = [&blob](const char* key) {
    std::vector<std::string> values;
    const auto found = blob.find(key);
    if (found != blob.end() && found->is_array()) {
      for (const auto& item : *found) {
        if (item.is_string()) values.push_back(item.get<std::string>());
      }
    }
    return values;
  };
  request.headers = strings("headers");
  request.allowed_hosts = strings("allowed_hosts");
  return request;
}

nlohmann::json MethodToJson(const InstallMethod& method) {
  return {{"kind", std::string(InstallKindName(method.kind))},
          {"appimage", method.appimage.string()},
          {"package", method.package},
          {"distro_version", method.distro_version},
          {"self_update", method.self_update},
          {"command", method.command},
          {"reason", method.reason}};
}

InstallMethod MethodFromJson(const nlohmann::json& blob) {
  InstallMethod method;
  if (!blob.is_object()) return method;
  const std::string kind = blob.value("kind", std::string());
  const struct {
    const char* name;
    InstallKind kind;
  } kKinds[] = {{"appimage", InstallKind::kAppImage},
                {"arch", InstallKind::kArch},
                {"deb", InstallKind::kDeb},
                {"rpm", InstallKind::kRpm},
                {"flatpak", InstallKind::kFlatpak},
                {"nix", InstallKind::kNix},
                {"source", InstallKind::kSource}};
  for (const auto& candidate : kKinds) {
    if (kind == candidate.name) method.kind = candidate.kind;
  }
  method.appimage = blob.value("appimage", std::string());
  method.package = blob.value("package", std::string());
  method.distro_version = blob.value("distro_version", std::string());
  method.self_update = blob.value("self_update", false);
  method.command = blob.value("command", std::string());
  method.reason = blob.value("reason", std::string());
  return method;
}

nlohmann::json EnvInput(const MelonUpdaterEnvironment& env) {
  return {{"data_root", env.data_root.string()},
          {"cache_root", env.cache_root.string()},
          {"running_version", env.running_version},
          {"public_key_pem", env.public_key_pem},
          {"method", MethodToJson(env.method)}};
}

int RunProgram(const std::vector<std::string>& argv) {
  std::vector<char*> args;
  for (const std::string& arg : argv)
    args.push_back(const_cast<char*>(arg.c_str()));
  args.push_back(nullptr);
  pid_t pid = -1;
  if (posix_spawnp(&pid, args[0], nullptr, nullptr, args.data(), environ) != 0) {
    return -1;
  }
  int status = 0;
  pid_t waited = -1;
  while ((waited = waitpid(pid, &status, 0)) < 0 && errno == EINTR) {
  }
  if (waited != pid) return -1;
  return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

extern "C" char* MsuOpTrampoline(const char* op, const char* input_json,
                                 void* ctx) {
  const std::string operation = op != nullptr ? op : "";
  const auto input =
      nlohmann::json::parse(input_json != nullptr ? input_json : "",
                            nullptr, false);
  const auto* env = static_cast<const MelonUpdaterEnvironment*>(ctx);
  nlohmann::json doc = nlohmann::json::object();
  if (operation == "fetch") {
    const HttpTransferRequest request =
        RequestFromJson(input.value("request", nlohmann::json::object()));
    const HttpBytesResult reply = env != nullptr && env->fetch
                                      ? env->fetch(request)
                                      : HttpBytesResult{};
    doc = {{"error", reply.error},
           {"bytes_b64", Base64Encode(reply.bytes)}};
  } else if (operation == "download") {
    const HttpTransferRequest request =
        RequestFromJson(input.value("request", nlohmann::json::object()));
    const std::filesystem::path destination =
        input.value("destination", std::string());
    const int progress_fd = input.value("progress_fd", -1);
    const HttpDownloadResult downloaded =
        env != nullptr && env->download
            ? env->download(request, destination, progress_fd)
            : HttpDownloadResult{};
    doc = {{"error", downloaded.error},
           {"sha256", downloaded.sha256},
           {"bytes_written", downloaded.bytes_written},
           {"final_url", downloaded.final_url}};
  } else if (operation == "run") {
    std::vector<std::string> argv;
    const auto found = input.find("argv");
    if (found != input.end() && found->is_array()) {
      for (const auto& item : *found) {
        if (item.is_string()) argv.push_back(item.get<std::string>());
      }
    }
    const int status = env != nullptr && env->run ? env->run(argv) : -1;
    doc = {{"status", status}};
  } else if (operation == "now") {
    doc = {{"now", env != nullptr && env->now ? env->now() : std::int64_t{0}}};
  } else if (operation == "parse_latest") {
    std::string error;
    const auto release = ParseLatestRelease(
        Base64Decode(input.value("body_b64", std::string())), &error);
    nlohmann::json assets = nlohmann::json::array();
    if (release) {
      for (const auto& asset : release->assets) {
        assets.push_back({{"name", asset.name},
                          {"url", asset.url},
                          {"size", asset.size}});
      }
      doc = {{"error", ""},
             {"version", release->version},
             {"page", release->page},
             {"assets", std::move(assets)}};
    } else {
      doc = {{"error", error}};
    }
  } else if (operation == "parse_sums") {
    std::string error;
    const auto table =
        ParseSums(Base64Decode(input.value("text_b64", std::string())), &error);
    if (table) {
      nlohmann::json entries = nlohmann::json::object();
      for (const auto& [name, hash] : *table) entries[name] = hash;
      doc = {{"error", ""}, {"entries", std::move(entries)}};
    } else {
      doc = {{"error", error}};
    }
  } else if (operation == "verify_ed25519") {
    std::string error;
    const bool ok = VerifyEd25519(
        Base64Decode(input.value("message_b64", std::string())),
        Base64Decode(input.value("signature_b64", std::string())),
        input.value("pem", std::string()), &error);
    doc = {{"ok", ok}, {"error", error}};
  } else if (operation == "asset_name") {
    const auto method = MethodFromJson(
        input.value("method", nlohmann::json::object()));
    const auto name =
        AssetNameFor(method, input.value("version", std::string()));
    doc = {{"name", name ? nlohmann::json(*name) : nlohmann::json(nullptr)}};
  } else if (operation == "compare") {
    const auto value = CompareVersions(input.value("a", std::string()),
                                       input.value("b", std::string()));
    doc = {{"value", value ? nlohmann::json(*value) : nlohmann::json(nullptr)}};
  } else if (operation == "read_state") {
    doc = {{"document",
            ReadStateFile(input.value("path", std::string()))}};
  } else if (operation == "write_state") {
    const bool ok = WriteStateFile(input.value("path", std::string()),
                                   input.value("document",
                                               nlohmann::json(nullptr)));
    doc = {{"ok", ok}};
  }
  return strdup(doc.dump().c_str());
}

const MelonUpdaterEnvironment* MsuEnvOf(const MelonUpdaterEnvironment& env) {
  return &env;
}

}  // namespace

std::string MelonStatus::ToJson() const {
  return nlohmann::json{
      {"installed", installed},
      {"latest", latest ? nlohmann::json(*latest) : nlohmann::json(nullptr)},
      {"installed_pending", installed_pending},
      {"page", page},
      {"kind", std::string(InstallKindName(method.kind))},
      {"package", method.package},
      {"checked_at", checked_at},
      {"newer", newer},
      {"can_install", can_install},
      {"command", method.command},
      {"note", note}}
      .dump();
}

std::optional<MelonStatus> CheckMelonRelease(
    const MelonUpdaterEnvironment& environment, bool force, bool offline,
    std::string* error) {
  nlohmann::json input = EnvInput(environment);
  input["force"] = force;
  input["offline"] = offline;
  const auto blob = MsuBlob(TakeMsuString(melon_msu_check(
      input.dump().c_str(), MsuAddressOf(&MsuOpTrampoline),
      const_cast<void*>(static_cast<const void*>(MsuEnvOf(environment))))));
  if (!blob.value("error", std::string()).empty() ||
      !blob.contains("status") || blob["status"].is_null()) {
    if (error != nullptr) *error = blob.value("error", std::string());
    return std::nullopt;
  }
  const auto& status = blob["status"];
  MelonStatus result;
  result.installed = status.value("installed", std::string());
  if (status.contains("latest") && status["latest"].is_string()) {
    result.latest = status["latest"].get<std::string>();
  }
  result.installed_pending =
      status.value("installed_pending", std::string());
  result.page = status.value("page", std::string());
  result.method =
      MethodFromJson(status.value("method", nlohmann::json::object()));
  result.checked_at = status.value("checked_at", std::int64_t{0});
  result.newer = status.value("newer", false);
  result.can_install = status.value("can_install", false);
  result.note = status.value("note", std::string());
  return result;
}

void CleanUpInterruptedInstall(const MelonUpdaterEnvironment& environment) {
  const nlohmann::json input = EnvInput(environment);
  (void)TakeMsuString(melon_msu_cleanup(
      input.dump().c_str(), MsuAddressOf(&MsuOpTrampoline),
      const_cast<void*>(static_cast<const void*>(MsuEnvOf(environment)))));
}

bool InstallMelonRelease(const MelonUpdaterEnvironment& environment,
                         int progress_fd, std::string* message,
                         std::string* error) {
  nlohmann::json input = EnvInput(environment);
  input["progress_fd"] = progress_fd;
  const auto blob = MsuBlob(TakeMsuString(melon_msu_install(
      input.dump().c_str(), MsuAddressOf(&MsuOpTrampoline),
      const_cast<void*>(static_cast<const void*>(MsuEnvOf(environment))))));
  if (blob.value("ok", false)) {
    if (message != nullptr) *message = blob.value("message", std::string());
    return true;
  }
  if (error != nullptr) *error = blob.value("error", std::string());
  return false;
}

MelonUpdaterEnvironment SystemMelonUpdaterEnvironment(
    std::filesystem::path data_root, std::filesystem::path cache_root,
    std::string running_version, std::string public_key_pem) {
  MelonUpdaterEnvironment env;
  env.data_root = std::move(data_root);
  env.cache_root = std::move(cache_root);
  env.running_version = std::move(running_version);
  env.public_key_pem = std::move(public_key_pem);
  env.method = DetectInstallMethod(SystemInstallProbe());
  env.fetch = DownloadBytes;
  env.download = [](const HttpTransferRequest& request,
                    const std::filesystem::path& destination, int progress_fd) {
    return DownloadFile(request, destination, progress_fd);
  };
  env.run = RunProgram;
  env.now = [] { return static_cast<std::int64_t>(std::time(nullptr)); };
  return env;
}

}  // namespace melon::update
