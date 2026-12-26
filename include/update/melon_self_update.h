#ifndef MELON_UPDATE_MELON_SELF_UPDATE_H_
#define MELON_UPDATE_MELON_SELF_UPDATE_H_

#include <chrono>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <string>
#include <vector>

#include "update/http_download.h"
#include "update/melon_install_method.h"

namespace melon::update {

inline constexpr char kMelonLatestReleaseUrl[] =
    "https://api.github.com/repos/dissering/Melon/releases/latest";
inline constexpr std::chrono::hours kMelonCheckInterval{6};

struct MelonUpdaterEnvironment {
  std::filesystem::path data_root;
  std::filesystem::path cache_root;
  std::string running_version;
  std::string public_key_pem;
  InstallMethod method;
  std::function<HttpBytesResult(const HttpTransferRequest&)> fetch;
  std::function<HttpDownloadResult(const HttpTransferRequest&,
                                   const std::filesystem::path&, int)>
      download;
  std::function<int(const std::vector<std::string>&)> run;
  std::function<std::int64_t()> now;
};

struct MelonStatus {
  std::string installed;
  std::optional<std::string> latest;
  std::string installed_pending;
  std::string page;
  InstallMethod method;
  std::int64_t checked_at = 0;
  bool newer = false;
  bool can_install = false;
  std::string note;

  std::string ToJson() const;
};

std::optional<MelonStatus> CheckMelonRelease(
    const MelonUpdaterEnvironment& environment, bool force, bool offline,
    std::string* error);

void CleanUpInterruptedInstall(const MelonUpdaterEnvironment& environment);

bool InstallMelonRelease(const MelonUpdaterEnvironment& environment,
                            int progress_fd, std::string* message,
                            std::string* error);

MelonUpdaterEnvironment SystemMelonUpdaterEnvironment(
    std::filesystem::path data_root, std::filesystem::path cache_root,
    std::string running_version, std::string public_key_pem);

}

#endif
