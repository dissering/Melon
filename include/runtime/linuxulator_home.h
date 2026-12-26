#ifndef MELON_RUNTIME_LINUXULATOR_HOME_H_
#define MELON_RUNTIME_LINUXULATOR_HOME_H_

#include <optional>
#include <string>
#include <string_view>

namespace melon::runtime {

bool IsFreeBsdKernelVersion(std::string_view version);

const char* X11CompositorBypassDefault(std::string_view proc_version);

std::string ReadProcVersion();

struct LinuxulatorHomeHost {
  std::string proc_version;
  std::string home;
  std::string compat_home_realpath;
  std::string proc_mounts;
};

std::optional<std::string> FindLinuxulatorShadowHome(
    const LinuxulatorHomeHost& host);

LinuxulatorHomeHost ReadLinuxulatorHomeHost();

std::string LinuxulatorShadowHomeWarning(const std::string& home,
                                         const std::string& shadow);

}

#endif
