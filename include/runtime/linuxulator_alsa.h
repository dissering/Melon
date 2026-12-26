#ifndef MELON_RUNTIME_LINUXULATOR_ALSA_H_
#define MELON_RUNTIME_LINUXULATOR_ALSA_H_

#include <filesystem>
#include <optional>
#include <string>

namespace melon::runtime {

struct LinuxulatorAlsaHost {
  std::string proc_version;
  bool alsa_config_path_set = false;
  std::string sdl_audio_driver;
  bool user_asoundrc = false;
  std::string system_asound_conf;
  bool oss_plugin_installed = false;
};

enum class LinuxulatorAlsaPlan {
  kLeaveAlone,
  kRouteToOss,
  kOssPluginMissing,
};

LinuxulatorAlsaPlan PlanLinuxulatorAlsa(const LinuxulatorAlsaHost& host);

LinuxulatorAlsaHost ReadLinuxulatorAlsaHost();

std::optional<std::filesystem::path> WriteLinuxulatorOssAlsaConfig(
    const std::filesystem::path& directory, std::string* error);

}

#endif
