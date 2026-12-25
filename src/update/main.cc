// SPDX-License-Identifier: Apache-2.0

// melon_updater command dispatch (path resolution and the command
// table) lives in the Rust updater-cli crate (crates/updater-cli);
// this file is the thin C++ wrapper/main behind the unchanged binary.
// Subsystem operations are forwarded through one op-dispatch
// trampoline to the existing Rust-backed C++ implementations.
#include <cstring>
#include <iostream>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

#include "update/android_manifest.h"
#include "update/apk_bundle.h"
#include "update/apk_signature.h"
#include "update/background_update_process.h"
#include "update/compatibility_catalog.h"
#include "update/github_provider.h"
#include "update/host_abi_deriver.h"
#include "melon_release_key.h"
#include "update/melon_self_update.h"
#include "update/payload_store.h"
#include "update/readiness_canary.h"
#include "update/update_config.h"
#include "update/update_coordinator.h"
#include "update/zip_archive.h"

#ifndef MELON_PROJECT_VERSION
#define MELON_PROJECT_VERSION "0.0.0"
#endif

extern "C" {
char* melon_cli_run(const char* input_json, size_t op_addr, void* op_ctx);
void melon_cli_free_string(char* text);
}

namespace {

std::string TakeCliString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_cli_free_string(text);
  return result;
}

template <typename Function>
size_t CliAddressOf(Function function) {
  size_t address = 0;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

std::string Base64DecodeCli(const std::string& text) {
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

std::string Base64EncodeCli(const std::string& data) {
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

melon::update::UpdatePaths CliPathsFromJson(const nlohmann::json& blob) {
  melon::update::UpdatePaths paths;
  if (!blob.is_object()) return paths;
  paths.config_file = blob.value("config_file", std::string());
  paths.data_root = blob.value("data_root", std::string());
  paths.cache_root = blob.value("cache_root", std::string());
  paths.state_root = blob.value("state_root", std::string());
  paths.compatibility_manifest =
      blob.value("compatibility_manifest", std::string());
  paths.signing_trust_manifest =
      blob.value("signing_trust_manifest", std::string());
  paths.runtime_binary = blob.value("runtime_binary", std::string());
  paths.runtime_launcher = blob.value("runtime_launcher", std::string());
  return paths;
}

melon::update::PayloadStore CliStore(const melon::update::UpdatePaths& paths) {
  return melon::update::PayloadStore(paths.data_root,
                                     paths.compatibility_manifest,
                                     paths.runtime_binary);
}

melon::update::MelonUpdaterEnvironment CliMelonEnv(
    const nlohmann::json& input) {
  const auto paths = CliPathsFromJson(
      input.value("paths", nlohmann::json::object()));
  return melon::update::SystemMelonUpdaterEnvironment(
      paths.data_root, paths.cache_root,
      input.value("version", std::string(MELON_PROJECT_VERSION)),
      input.value("public_key_pem", std::string(kMelonReleasePublicKey)));
}

extern "C" char* CliOpTrampoline(const char* op, const char* input_json,
                                 void* /*ctx*/) {
  const std::string operation = op != nullptr ? op : "";
  const auto input =
      nlohmann::json::parse(input_json != nullptr ? input_json : "",
                            nullptr, false);
  nlohmann::json doc = nlohmann::json::object();
  if (operation == "github_check_latest") {
    const auto latest = melon::update::GitHubProvider().CheckLatest();
    doc = {{"error", latest.error},
           {"version_name", latest.version_name},
           {"version_code", latest.version_code}};
  } else if (operation == "store_status") {
    const auto paths = CliPathsFromJson(input.value("paths", nlohmann::json::object()));
    std::string error;
    const std::string status = CliStore(paths).StatusJson(&error);
    doc = {{"error", error}, {"json", status}};
  } else if (operation == "store_verify_current") {
    const auto paths = CliPathsFromJson(input.value("paths", nlohmann::json::object()));
    const auto current = CliStore(paths).VerifyCurrent();
    doc = {{"error", current.error}, {"payload_id", current.payload_id}};
  } else if (operation == "store_rollback") {
    const auto paths = CliPathsFromJson(input.value("paths", nlohmann::json::object()));
    const auto rolled_back = CliStore(paths).Rollback();
    doc = {{"error", rolled_back.error},
           {"payload_id", rolled_back.payload_id}};
  } else if (operation == "verify_apk_signature") {
    const auto signature = melon::update::VerifyApkSignature(
        input.value("path", std::string()));
    nlohmann::json certs = nlohmann::json::array();
    for (const auto& cert : signature.certificate_sha256) certs.push_back(cert);
    doc = {{"error", signature.error}, {"certificates", std::move(certs)}};
  } else if (operation == "read_zip_entry") {
    const auto read = melon::update::ReadZipEntry(
        input.value("path", std::string()),
        input.value("entry", std::string()),
        input.value("maximum", std::size_t{0}));
    doc = {{"error", read.error},
           {"bytes_b64", read ? Base64EncodeCli(read.bytes) : std::string()}};
  } else if (operation == "parse_manifest") {
    const auto identity = melon::update::ParseAndroidManifest(
        Base64DecodeCli(input.value("bytes_b64", std::string())));
    doc = {{"error", identity.error},
           {"package_name", identity.package_name},
           {"version_name", identity.version_name},
           {"split_name", identity.split_name},
           {"version_code", identity.version_code}};
  } else if (operation == "load_catalog") {
    const auto catalog = melon::update::LoadCompatibilityCatalog(
        input.value("path", std::string()));
    nlohmann::json profiles = nlohmann::json::array();
    if (catalog) {
      for (const auto& profile : catalog.profiles) {
        profiles.push_back({{"version_name", profile.version_name},
                            {"version_code", profile.version_code},
                            {"elf_build_id", profile.elf_build_id}});
      }
    }
    doc = {{"error", catalog.error}, {"profiles", std::move(profiles)}};
  } else if (operation == "prepare_payload") {
    std::vector<std::filesystem::path> archives;
    const auto found = input.find("archives");
    if (found != input.end() && found->is_array()) {
      for (const auto& item : *found) {
        if (item.is_string()) archives.emplace_back(item.get<std::string>());
      }
    }
    const auto expected = input.value("expected", nlohmann::json::object());
    melon::update::ExpectedPayloadIdentity identity;
    identity.version_name = expected.value("version_name", std::string());
    identity.version_code = expected.value("version_code", std::uint64_t{0});
    const std::string build_id =
        expected.value("exact_build_id", std::string());
    if (!build_id.empty()) identity.exact_build_id = build_id;
    const auto prepared = melon::update::PreparePayloadFromArchives(
        archives, identity, input.value("trust_manifest", std::string()),
        input.value("workspace", std::string()),
        input.value("source", std::string()));
    doc = {{"error", prepared.error}, {"directory", prepared.directory.string()}};
  } else if (operation == "derive_host_abi") {
    melon::update::HostAbiDerivationOptions options;
    options.output_directory = input.value("output_directory", std::string());
    options.reference_library = input.value("reference_library", std::string());
    options.reference_profile = input.value("reference_profile", std::string());
    options.candidate_payload_directory =
        input.value("candidate_payload_directory", std::string());
    const auto found = input.find("reference_compatibility_manifests");
    if (found != input.end() && found->is_array()) {
      for (const auto& item : *found) {
        if (item.is_string()) {
          options.reference_compatibility_manifests.emplace_back(
              item.get<std::string>());
        }
      }
    }
    const auto derived = melon::update::DeriveHostAbiProfile(options);
    doc = {{"error", derived.error},
           {"profile", derived.profile.string()},
           {"compatibility_manifest",
            derived.compatibility_manifest.string()}};
  } else if (operation == "load_update_config") {
    const auto config = melon::update::LoadUpdateConfig(
        input.value("path", std::string()));
    doc = {{"error", config.error}, {"melon", config.config.melon}};
  } else if (operation == "parse_canary_backend") {
    melon::update::CanaryGraphicsBackend backend{};
    const bool ok = melon::update::ParseCanaryGraphicsBackend(
        input.value("name", std::string()), &backend);
    doc = {{"value", ok ? nlohmann::json(static_cast<int>(backend))
                       : nlohmann::json(nullptr)}};
  } else if (operation == "enter_background") {
    const bool entered = melon::update::EnterBackgroundUpdateMode(
        static_cast<pid_t>(input.value("parent_pid", 0)));
    doc = {{"entered", entered}};
  } else if (operation == "run_update") {
    const auto paths = CliPathsFromJson(input.value("paths", nlohmann::json::object()));
    const auto request_json =
        input.value("request", nlohmann::json::object());
    melon::update::UpdateRequest request;
    request.startup_preflight =
        request_json.value("startup_preflight", false);
    request.install_waiting = request_json.value("install_waiting", false);
    request.check_latest = request_json.value("check_latest", true);
    request.run_canary = request_json.value("run_canary", true);
    request.download_only = request_json.value("download_only", false);
    request.force_run_latest =
        request_json.value("force_run_latest", false);
    request.canary_graphics_backend =
        static_cast<melon::update::CanaryGraphicsBackend>(
            request_json.value("canary_graphics_backend", 0));
    request.progress_fd = request_json.value("progress_fd", -1);
    const auto updated = melon::update::RunUpdate(paths, request);
    nlohmann::json warnings = nlohmann::json::array();
    for (const auto& warning : updated.warnings) warnings.push_back(warning);
    doc = {{"error", updated.error},
           {"message", updated.message},
           {"outdated", updated.outdated},
           {"payload_id", updated.payload_id},
           {"warnings", std::move(warnings)}};
  } else if (operation == "melon_check") {
    const auto env = CliMelonEnv(input);
    std::string error;
    const auto status = melon::update::CheckMelonRelease(
        env, input.value("force", false), input.value("offline", false),
        &error);
    if (!status) {
      doc = {{"error", error}, {"status", nullptr}};
    } else {
      doc = {{"error", ""},
             {"status",
              {{"to_json", status->ToJson()},
               {"newer", status->newer},
               {"can_install", status->can_install},
               {"latest", status->latest
                              ? nlohmann::json(*status->latest)
                              : nlohmann::json(nullptr)},
               {"method_kind",
                std::string(melon::update::InstallKindName(
                    status->method.kind))}}}};
    }
  } else if (operation == "melon_cleanup") {
    melon::update::CleanUpInterruptedInstall(CliMelonEnv(input));
  } else if (operation == "melon_install") {
    std::string message;
    std::string error;
    const bool ok = melon::update::InstallMelonRelease(
        CliMelonEnv(input), input.value("progress_fd", -1), &message, &error);
    doc = {{"ok", ok}, {"message", message}, {"error", error}};
  }
  return strdup(doc.dump().c_str());
}

}  // namespace

int main(int argc, char** argv) {
  std::vector<std::string> args;
  for (int index = 1; index < argc; ++index) {
    args.emplace_back(argv[index] != nullptr ? argv[index] : "");
  }
  const nlohmann::json input = {
      {"args", args},
      {"version", std::string(MELON_PROJECT_VERSION)},
      {"public_key_pem", std::string(kMelonReleasePublicKey)}};
  const std::string contents = TakeCliString(melon_cli_run(
      input.dump().c_str(), CliAddressOf(&CliOpTrampoline), nullptr));
  const auto blob =
      nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return 1;
  const std::string out = blob.value("stdout", std::string());
  const std::string err = blob.value("stderr", std::string());
  if (!out.empty()) std::cout << out << std::flush;
  if (!err.empty()) std::cerr << err << std::flush;
  return blob.value("exit_code", 1);
}
