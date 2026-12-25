// SPDX-License-Identifier: Apache-2.0

// Host Vulkan ICD selection and the graphics launch policy (manifest
// scanning, GPU/driver matching, forked-child Vulkan and ICD-load
// probes, environment publication) live in the Rust graphics-policy
// crate (crates/graphics-policy); this file is the thin C++ wrapper
// behind the unchanged header API.
#include "runtime/graphics_launch_policy.h"

#include <cstdint>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_glp_select_manifest(const char* directories_json,
                                const char* vendor);
char* melon_glp_icd_directories(const char* xdg_data_home,
                                const char* xdg_data_dirs, const char* home);
char* melon_glp_select_host_icd(const char* input_json);
int melon_glp_probe_devices();
char* melon_glp_detect_gpus();
char* melon_glp_host_library_directories(const char* ld_so_conf);
char* melon_glp_icd_manifest_library(const char* manifest);
char* melon_glp_resolve_icd_library(const char* input_json);
int melon_glp_load_pinned_icds(const char* manifests);
char* melon_glp_apply_policy(const char* input_json);
void melon_glp_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

template <typename T>
std::vector<T> ParseArray(const std::string& contents);

template <>
std::vector<std::filesystem::path> ParseArray<std::filesystem::path>(
    const std::string& contents) {
  std::vector<std::filesystem::path> paths;
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_array()) {
    for (const auto& item : blob) {
      if (item.is_string()) paths.emplace_back(item.get<std::string>());
    }
  }
  return paths;
}

std::string TakeGlpString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_glp_free_string(text);
  return result;
}

nlohmann::json GlpBlob(const std::string& contents) {
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return nlohmann::json::object();
  return blob;
}

std::string PathsToJson(const std::vector<std::filesystem::path>& paths) {
  nlohmann::json array = nlohmann::json::array();
  for (const auto& path : paths) array.push_back(path.string());
  return array.dump();
}

}  // namespace

std::string SelectVulkanIcdManifest(
    const std::vector<std::filesystem::path>& directories,
    std::string_view vendor) {
  return TakeGlpString(melon_glp_select_manifest(
      PathsToJson(directories).c_str(), std::string(vendor).c_str()));
}

std::vector<std::filesystem::path> VulkanIcdDirectories(
    const char* xdg_data_home, const char* xdg_data_dirs, const char* home) {
  return ParseArray<std::filesystem::path>(TakeGlpString(
      melon_glp_icd_directories(xdg_data_home, xdg_data_dirs, home)));
}

HostVulkanDevices ProbeHostVulkanDevices() {
  switch (melon_glp_probe_devices()) {
    case 0:
      return HostVulkanDevices::kHardware;
    case 1:
      return HostVulkanDevices::kSoftwareOnly;
    case 2:
      return HostVulkanDevices::kNone;
    default:
      return HostVulkanDevices::kUnknown;
  }
}

std::vector<HostGpu> DetectHostGpus() {
  std::vector<HostGpu> gpus;
  const auto blob = nlohmann::json::parse(
      TakeGlpString(melon_glp_detect_gpus()), nullptr, false);
  if (blob.is_array()) {
    for (const auto& item : blob) {
      HostGpu gpu;
      gpu.vendor = static_cast<unsigned int>(item.value("vendor", 0u));
      gpu.kernel_driver = item.value("kernel_driver", std::string());
      gpus.push_back(std::move(gpu));
    }
  }
  return gpus;
}

std::vector<std::filesystem::path> HostLibraryDirectories(
    const std::filesystem::path& ld_so_conf) {
  return ParseArray<std::filesystem::path>(TakeGlpString(
      melon_glp_host_library_directories(ld_so_conf.string().c_str())));
}

std::string IcdManifestLibrary(const std::filesystem::path& manifest) {
  return TakeGlpString(
      melon_glp_icd_manifest_library(manifest.string().c_str()));
}

VulkanIcdSelection SelectHostVulkanIcd(
    const std::vector<HostGpu>& gpus,
    const std::vector<std::filesystem::path>& directories,
    bool prefer_discrete) {
  nlohmann::json gpu_array = nlohmann::json::array();
  for (const auto& gpu : gpus) {
    gpu_array.push_back(
        {{"vendor", gpu.vendor}, {"kernel_driver", gpu.kernel_driver}});
  }
  const nlohmann::json input = {{"gpus", std::move(gpu_array)},
                                {"directories",
                                 nlohmann::json::parse(
                                     PathsToJson(directories), nullptr, false)},
                                {"prefer_discrete", prefer_discrete}};
  const auto blob = GlpBlob(
      TakeGlpString(melon_glp_select_host_icd(input.dump().c_str())));
  VulkanIcdSelection selection;
  selection.manifest = blob.value("manifest", std::string());
  selection.vendor = blob.value("vendor", 0u);
  const auto skipped = blob.find("skipped");
  if (skipped != blob.end() && skipped->is_array()) {
    for (const auto& item : *skipped) {
      if (item.is_string()) selection.skipped.push_back(item.get<std::string>());
    }
  }
  return selection;
}

HostIcdLoad ResolveHostIcdLibrary(
    const std::string& library,
    const std::vector<std::filesystem::path>& directories) {
  const nlohmann::json input = {
      {"library", library},
      {"directories",
       nlohmann::json::parse(PathsToJson(directories), nullptr, false)}};
  const auto blob = GlpBlob(
      TakeGlpString(melon_glp_resolve_icd_library(input.dump().c_str())));
  HostIcdLoad load;
  switch (blob.value("outcome", 2)) {
    case 0:
      load.outcome = HostIcdLoad::Outcome::kLoads;
      break;
    case 1:
      load.outcome = HostIcdLoad::Outcome::kFails;
      break;
    default:
      load.outcome = HostIcdLoad::Outcome::kUnknown;
      break;
  }
  const auto preloads = blob.find("preloads");
  if (preloads != blob.end() && preloads->is_array()) {
    for (const auto& item : *preloads) {
      if (item.is_string()) load.preloads.push_back(item.get<std::string>());
    }
  }
  load.error = blob.value("error", std::string());
  return load;
}

bool LoadPinnedHostIcds(const std::string& manifests) {
  return melon_glp_load_pinned_icds(manifests.c_str()) != 0;
}

bool ApplyGraphicsLaunchPolicy(RuntimeConfig* runtime_config,
                               std::string* error, HostVulkanProbe probe,
                               HostGpuDetector /*detect_gpus*/,
                               HostIcdLoader /*load_icds*/) {
  for (;;) {
    const RuntimeConfig& config = *runtime_config;
    const nlohmann::json input = {
        {"backend_name", config.graphics_backend_name()},
        {"backend_unknown", config.graphics_backend() ==
                                GraphicsBackend::kUnknown},
        {"is_vulkan", config.graphics_backend() == GraphicsBackend::kVulkan},
        {"vsync_mode", config.vsync_mode()},
        {"frame_rate_unlimited",
         config.active_frame_rate().mode == FrameRateLimitMode::kUnlimited},
        {"probe_enabled", probe != nullptr}};
    const auto blob = GlpBlob(
        TakeGlpString(melon_glp_apply_policy(input.dump().c_str())));
    if (!blob.value("ok", false)) {
      if (error != nullptr) *error = blob.value("error", std::string());
      return false;
    }
    if (!blob.value("switch_to_opengl", false)) {
      return true;
    }
    // The Rust policy found no hardware Vulkan device: switch to OpenGL
    // and re-apply, mirroring the original recursion (probe disabled).
    runtime_config->UseGraphicsBackend("opengl");
    probe = nullptr;
  }
}

}  // namespace runtime
}  // namespace melon
