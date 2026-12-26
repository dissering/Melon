#ifndef MELON_UI_LAUNCHER_MODEL_H_
#define MELON_UI_LAUNCHER_MODEL_H_

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <ctime>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/server_history.h"
#include "ui/settings_model.h"

namespace melon::ui {

using melon::ui::Setting;

inline constexpr std::string_view kQuickSettingsKey = "launcher.quick_settings";
inline constexpr char kQuickSettingsVariable[] = "MELON_QUICK_SETTINGS";
inline constexpr std::size_t kQuickSettingsMax = 4;
inline constexpr std::string_view kOpenGameDirectlyKey = "launcher.open_game_directly";
inline constexpr std::string_view kCheckServersKey = "launcher.check_servers";
inline constexpr std::string_view kVrPlayButtonKey = "vr.play_button";

inline constexpr std::string_view kHomeBackgroundKey = "launcher.home_background";
inline constexpr char kHomeBackgroundVariable[] = "MELON_HOME_BACKGROUND";
inline constexpr std::string_view kHomeBackgroundImageKey =
    "launcher.home_background_image";
inline constexpr char kHomeBackgroundImageVariable[] =
    "MELON_HOME_BACKGROUND_IMAGE";

inline constexpr std::string_view kWindowOpacityKey = "launcher.window_opacity";
inline constexpr char kWindowOpacityVariable[] = "MELON_WINDOW_OPACITY";
inline constexpr int kWindowOpacityMinimum = 50;

inline constexpr std::string_view kAfterPlayKey = "launcher.after_play";
inline constexpr char kAfterPlayVariable[] = "MELON_AFTER_PLAY";
inline constexpr std::string_view kReopenAfterGameKey =
    "launcher.reopen_after_game";
inline constexpr char kReopenAfterGameVariable[] = "MELON_REOPEN_AFTER_GAME";

enum class AfterPlay { kKeep, kMinimize, kClose };
AfterPlay AfterPlayInUse(std::string_view saved, const char* variable);
bool ReopensAfterGame(AfterPlay after_play, std::string_view saved,
                      const char* variable);

class GameWatch {
 public:
  using Time = std::chrono::steady_clock::time_point;
  enum class Event { kNone, kShown, kClosed, kCrashed, kNotStarted };

  static constexpr std::chrono::seconds kQuiet{2};
  static constexpr std::chrono::seconds kStartTimeout{30};

  void Launched(Time now);
  Event Update(bool lock_held, std::string_view state, Time now);

  bool running() const { return running_; }
  bool starting() const { return starting_; }

 private:
  bool running_ = false;
  bool starting_ = false;
  Time launched_;
  Time last_held_;
};

int WindowOpacityInUse(std::string_view saved, const char* variable);

enum class HomeBackground { kMelon, kOff, kCustom };

struct HomeBackgroundChoice {
  HomeBackground kind = HomeBackground::kOff;
  std::string image;
};

HomeBackgroundChoice HomeBackgroundInUse(std::string_view saved, const char* variable,
                                         std::string_view saved_image,
                                         const char* image_variable);

struct QuickSettingCandidate {
  const Setting* setting = nullptr;
  std::string_view page_title;
  std::string_view context;
};

std::vector<QuickSettingCandidate> QuickSettingCandidates();
std::string_view QuickSettingContext(std::string_view key);

std::vector<const Setting*> ChosenQuickSettings(std::string_view saved);
std::string_view QuickSettingsInUse(std::string_view saved, const char* variable);
std::string FormatQuickSettings(const std::vector<const Setting*>& settings);

struct ServerDay {
  std::string label;
  std::vector<melon::session::PastServer> servers;
};

std::vector<ServerDay> GroupServersByDay(
    const std::vector<melon::session::PastServer>& servers,
    std::time_t now);
std::vector<melon::session::PastServer> RecentServers(
    const std::vector<melon::session::PastServer>& servers,
    std::size_t count);
std::string NewestInviteLink(
    const std::vector<melon::session::PastServer>& servers);

std::string ServerName(const melon::session::PastServer& server);
std::string ServerKind(const melon::session::PastServer& server);
std::string PlayedAgo(std::int64_t played, std::time_t now);

struct UpdateStripFacts {
  std::string roblox_installed;
  std::string roblox_newer;
  bool roblox_refused = false;
  bool roblox_updating = false;
  bool roblox_automatic = false;
  std::string melon_version;
  std::string melon_latest;
  bool melon_can_install = false;
  bool melon_installing = false;
  bool game_running = false;
};

enum class UpdateStripAction { kNone, kRoblox, kMelon, kMelonHowTo };

struct UpdateStrip {
  std::string title;
  bool urgent = false;
  std::string button;
  bool button_enabled = true;
  UpdateStripAction action = UpdateStripAction::kNone;
};

UpdateStrip DescribeUpdateStrip(const UpdateStripFacts& facts);

bool InstallsRobloxNow(const UpdateStripFacts& facts, std::string_view tried);

std::string ReadAutoInstallTried(const std::filesystem::path& marker);
bool RememberAutoInstallTried(const std::filesystem::path& marker,
                              std::string_view version);

std::string DownloadSizeText(std::uint64_t bytes);
std::string HomeStatusText(bool game_starting, bool game_running,
                           std::string_view roblox_version,
                           std::uint64_t download_bytes);

}

#endif
