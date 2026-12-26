#ifndef MELON_UPDATE_MELON_INSTALL_METHOD_H_
#define MELON_UPDATE_MELON_INSTALL_METHOD_H_

#include <filesystem>
#include <functional>
#include <optional>
#include <string>
#include <string_view>

namespace melon::update {

enum class InstallKind { kAppImage, kArch, kDeb, kRpm, kFlatpak, kNix, kSource };

std::string_view InstallKindName(InstallKind kind);

struct InstallMethod {
  InstallKind kind = InstallKind::kSource;
  std::filesystem::path appimage;
  std::string package;
  std::string distro_version;
  bool self_update = false;
  std::string command;
  std::string reason;
};

struct InstallProbe {
  std::filesystem::path executable;
  std::optional<std::string> appimage_variable;
  bool flatpak = false;
  std::string os_id;
  std::string os_version_id;
  std::function<std::optional<std::string>(std::string_view manager,
                                           const std::filesystem::path& path)>
      owner;
  std::function<bool(std::string_view program)> has_program;
  std::function<bool(const std::filesystem::path& file)> writable_regular_file;
};

InstallMethod DetectInstallMethod(const InstallProbe& probe);

InstallProbe SystemInstallProbe();

}

#endif
