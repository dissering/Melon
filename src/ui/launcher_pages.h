#ifndef MELON_UI_LAUNCHER_PAGES_H_
#define MELON_UI_LAUNCHER_PAGES_H_

#include <gtk/gtk.h>

#include <cstdint>
#include <filesystem>
#include <functional>
#include <string>
#include <string_view>
#include <vector>

namespace melon::ui {

inline constexpr int kPageMaxWidth = 900;
inline constexpr int kPageMargin = 14;
inline constexpr int kPageMarginTop = 24;

struct LauncherHost {
  std::filesystem::path servers_file;
  std::filesystem::path place_cache;
  std::filesystem::path data_root;
  std::string roblox_version;
  std::uint64_t roblox_download_bytes = 0;
  std::function<std::string(std::string_view key)> value;
  std::function<bool(std::string_view key)> active;
  std::function<void(std::string_view key, const std::string& value)> set;
  std::function<void(std::string_view key, const std::string& value)> save;
  std::function<void(std::string_view page)> open_page;
  std::function<void(const std::string& link)> launch;
  std::function<void()> play_vr;
  std::function<void(const std::string& text)> toast;
  std::function<GtkWidget*(int size)> logo;
};

struct LauncherPages {
  GtkWidget* home = nullptr;
  GtkWidget* servers = nullptr;
  GtkWidget* bar = nullptr;
  GtkWidget* version_slot = nullptr;
  std::vector<GtkWidget*> tile_rows;
  std::function<void()> refresh;
  std::function<void(bool starting, bool running)> set_game_state;
  std::function<void()> refresh_history;
  std::function<bool()> has_last_server;
  std::function<void()> rejoin_last_server;
  std::function<std::string()> last_server_link;
  std::function<void(bool updating)> set_updating;
  std::function<void(const std::string& version)> set_roblox_version;
};

LauncherPages BuildLauncherPages(LauncherHost host);

}

#endif
