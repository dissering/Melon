#ifndef MELON_RUNTIME_PAYLOAD_UPDATE_PREFLIGHT_H_
#define MELON_RUNTIME_PAYLOAD_UPDATE_PREFLIGHT_H_

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <functional>
#include <mutex>
#include <string>
#include <string_view>
#include <thread>

#include <nlohmann/json.hpp>

#include "runtime/environment.h"
#include "runtime/runtime_paths.h"

namespace melon {
namespace runtime {

struct PayloadUpdatePreflightResult {
  bool attempted = false;
  std::string error;
  std::string details;

  explicit operator bool() const { return error.empty(); }
};

PayloadUpdatePreflightResult RunPayloadUpdatePreflight(
    const Environment& environment, const RuntimePaths& paths,
    bool force_run_latest = false, bool install_waiting = false);

struct LatestRoblox {
  std::string version_name;
  std::uint64_t version_code = 0;
};

bool RobloxUpdateChecksOff(const Environment& environment);

LatestRoblox CheckLatestRoblox(const Environment& environment,
                               const RuntimePaths& paths);

PayloadUpdatePreflightResult RunRobloxUpdate(
    const Environment& environment, const RuntimePaths& paths,
    const std::string& target_version_name = {},
    std::uint64_t target_version_code = 0);

std::string DescribeUpdateFailure(std::string_view details);

std::string ReadRobloxUpgradeAction(const nlohmann::json& reply);

std::string QueryRobloxUpgradeAction(const std::string& version_name,
                                     const std::atomic<bool>* cancel);

using UpgradeActionQuery = std::function<std::string(
    const std::string& version_name, const std::atomic<bool>* cancel)>;

std::string ActiveVersionName(const RuntimePaths& paths);

struct MelonUpdateNeed {
  bool required = false;
  std::string installed_roblox;
  std::string newest_roblox;
};

MelonUpdateNeed AssessMelonUpdateNeed(const RuntimePaths& paths,
                                            std::string_view runtime_build_id,
                                            const UpgradeActionQuery& ask_roblox);

struct MelonUpdaterStatus {
  std::string error;
  std::string installed;
  std::string installed_pending;
  bool newer = false;
  bool can_install = false;
  std::string kind;
  std::string latest;
  std::string command;
  std::string note;
};

enum class MelonCheck { kCached, kOffline, kForce };

MelonUpdaterStatus ReadMelonUpdaterStatus(const Environment& environment,
                                                const RuntimePaths& paths,
                                                MelonCheck check);

PayloadUpdatePreflightResult RunMelonInstall(const Environment& environment,
                                                const RuntimePaths& paths);

class BackgroundPayloadUpdate final {
 public:
  ~BackgroundPayloadUpdate();
  void Start(const Environment& environment, const RuntimePaths& paths,
             std::chrono::milliseconds interval = std::chrono::minutes(30),
             UpgradeActionQuery ask_roblox = {});
  void Stop();

 private:
  std::mutex mutex_;
  std::condition_variable wake_;
  std::thread worker_;
  bool stopped_ = false;
  std::atomic<bool> cancel_{false};
  int child_ = -1;
};

}
}

#endif
