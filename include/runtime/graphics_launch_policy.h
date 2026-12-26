#ifndef MELON_RUNTIME_GRAPHICS_LAUNCH_POLICY_H_
#define MELON_RUNTIME_GRAPHICS_LAUNCH_POLICY_H_

#include <filesystem>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/runtime_config.h"

namespace melon {
namespace runtime {

std::string SelectVulkanIcdManifest(
    const std::vector<std::filesystem::path>& directories,
    std::string_view vendor);

struct HostGpu {
  unsigned int vendor = 0;
  std::string kernel_driver;
};

struct VulkanIcdSelection {
  std::string manifest;
  unsigned int vendor = 0;
  std::vector<std::string> skipped;
};

VulkanIcdSelection SelectHostVulkanIcd(
    const std::vector<HostGpu>& gpus,
    const std::vector<std::filesystem::path>& directories,
    bool prefer_discrete);

std::vector<std::filesystem::path> VulkanIcdDirectories(
    const char* xdg_data_home, const char* xdg_data_dirs, const char* home);

enum class HostVulkanDevices { kHardware, kSoftwareOnly, kNone, kUnknown };

HostVulkanDevices ProbeHostVulkanDevices();

using HostVulkanProbe = HostVulkanDevices (*)();

std::vector<HostGpu> DetectHostGpus();

using HostGpuDetector = std::vector<HostGpu> (*)();

std::vector<std::filesystem::path> HostLibraryDirectories(
    const std::filesystem::path& ld_so_conf);

std::string IcdManifestLibrary(const std::filesystem::path& manifest);

struct HostIcdLoad {
  enum class Outcome { kLoads, kFails, kUnknown };
  Outcome outcome = Outcome::kUnknown;
  std::vector<std::string> preloads;
  std::string error;
};

HostIcdLoad ResolveHostIcdLibrary(
    const std::string& library,
    const std::vector<std::filesystem::path>& directories);

bool LoadPinnedHostIcds(const std::string& manifests);

using HostIcdLoader = bool (*)(const std::string& manifests);

bool ApplyGraphicsLaunchPolicy(RuntimeConfig* config,
                               std::string* error = nullptr,
                               HostVulkanProbe probe = ProbeHostVulkanDevices,
                               HostGpuDetector detect_gpus = DetectHostGpus,
                               HostIcdLoader load_icds = LoadPinnedHostIcds);

}
}

#endif
