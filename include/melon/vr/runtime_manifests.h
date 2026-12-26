#pragma once

#include <string>
#include <vector>

namespace melon::vr {

std::vector<std::string> VrRuntimeManifestCandidates(
    const std::string& preference, const std::string& home,
    const std::string& config_home, const std::string& config_dirs);
std::string SelectVrRuntimeManifest(const std::string& explicit_manifest,
                                    const std::vector<std::string>& candidates);
struct VrRuntimeDiscovery {
  std::vector<std::string> candidates;
  std::string reason;
};
VrRuntimeDiscovery DiscoverVrRuntime(
    const std::string& preference, const std::string& home,
    const std::string& config_home, const std::string& config_dirs,
    const std::string& runtime_dir, const std::string& proc_root = "/proc");
std::string RunningSteamVrManifest(const std::string& proc_root = "/proc");
bool VrRuntimeInstalled(const std::string& preference, const std::string& home,
                        const std::string& config_home,
                        const std::string& config_dirs);
struct VrRuntimeCheck {
  std::string runtime;
  std::string missing;
};
VrRuntimeCheck CheckVrRuntime(const std::string& preference,
                              const std::string& manifest,
                              const std::string& home,
                              const std::string& config_home,
                              const std::string& config_dirs,
                              const std::string& runtime_dir,
                              const std::string& proc_root = "/proc");
std::string VrRuntimeMissing(const std::string& preference,
                             const std::string& manifest,
                             const std::string& home,
                             const std::string& config_home,
                             const std::string& config_dirs,
                             const std::string& runtime_dir,
                             const std::string& proc_root = "/proc");

}
