#ifndef MELON_PLUGINS_MELON_PLUGINS_H_
#define MELON_PLUGINS_MELON_PLUGINS_H_

#include <cstdint>
#include <filesystem>
#include <memory>
#include <string_view>

#include <nlohmann/json.hpp>

#include "plugins/host.h"
#include "plugins/melon/game_phase_feed.h"
#include "plugins/melon/media_watcher.h"
#include "plugins/melon/panel_renderer.h"
#include "runtime/discord_rpc.h"
#include "runtime/environment.h"
#include "runtime/roblox_experience_presence.h"
#include "runtime/server_monitor.h"

namespace melon::plugins {

// Melon's side of the plugin host. Going out of scope sends session.stop
// and gives plugins up to 300 ms to finish.
class MelonPlugins {
 public:
  MelonPlugins(const melon::runtime::Environment& environment,
                  const std::filesystem::path& config_root,
                  const std::filesystem::path& config_file,
                  const std::filesystem::path& data_root,
                  std::int64_t account_user_id,
                  melon::runtime::DiscordRpcSession& discord,
                  melon::runtime::ServerMonitor& server);
  ~MelonPlugins();
  MelonPlugins(const MelonPlugins&) = delete;
  MelonPlugins& operator=(const MelonPlugins&) = delete;

  void Publish(std::string_view event, const nlohmann::json& payload);

  // Queues game.phase for plugins, then calls `next`.
  melon::runtime::RobloxExperiencePresenceObserver observer(
      melon::runtime::RobloxExperiencePresenceObserver next);

 private:
  static void Notify(void* context, melon::runtime::RobloxExperiencePresencePhase phase,
                     const melon::runtime::RobloxExperienceLaunchRequest* request);
  ServiceReply Serve(const ServiceCall& call);

  std::filesystem::path config_file_;
  melon::runtime::DiscordRpcSession& discord_;
  melon::runtime::ServerMonitor& server_;
  melon::runtime::RobloxExperiencePresenceObserver next_;
  // Outlives host_, which draws through it.
  std::unique_ptr<PanelRenderer> panels_;
  std::unique_ptr<PluginHost> host_;
  // Destroyed before host_ shuts down.
  std::unique_ptr<GamePhaseFeed> feed_;
  std::unique_ptr<MediaWatcher> media_;
};

}

#endif
