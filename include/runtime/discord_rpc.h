#ifndef MELON_RUNTIME_DISCORD_RPC_H_
#define MELON_RUNTIME_DISCORD_RPC_H_

#include <cstdint>
#include <memory>
#include <optional>
#include <string>

#include "runtime/roblox_experience_presence.h"
#include "runtime/runtime_config.h"

namespace melon {
namespace runtime {

struct DiscordRpcActivity {
  std::string name;
  std::string details;
  std::string state;
  std::optional<int64_t> start_timestamp;
  std::string large_image;
  std::string large_text;
  std::string small_image;
  std::string small_text;
  std::string button_label;
  std::string button_url;
};

inline constexpr char kDiscordJoinPage[] =
    "https://dissering.github.io/melon/join.html";

bool IsPublicDiscordJoin(const RobloxExperienceLaunchRequest& request);
std::string BuildDiscordJoinUrl(const RobloxExperienceLaunchRequest& request);
DiscordRpcActivity BuildDiscordRpcActivity(
    const DiscordRpcConfig& config, RobloxExperiencePresencePhase phase,
    const RobloxExperienceLaunchRequest* request, std::string place_name,
    int64_t session_started_at, std::string place_icon_url = {},
    std::string creator_name = {});

class DiscordRpcSession final {
 public:
  explicit DiscordRpcSession(DiscordRpcConfig config);
  ~DiscordRpcSession();

  DiscordRpcSession(const DiscordRpcSession&) = delete;
  DiscordRpcSession& operator=(const DiscordRpcSession&) = delete;

  bool Start(std::string* detail = nullptr);
  void Stop();
  void Reconfigure(const DiscordRpcConfig& config);
  RobloxExperiencePresenceObserver observer();

 private:
  class Impl;
  static void Notify(void* context, RobloxExperiencePresencePhase phase,
                     const RobloxExperienceLaunchRequest* request);

  std::unique_ptr<Impl> impl_;
};

}
}

#endif
