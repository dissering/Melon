#include "launcher_pages.h"
#include "runtime/session_log.h"

#include <adwaita.h>
#include <time.h>

#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstdlib>
#include <ctime>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <set>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include <nlohmann/json.hpp>

#include "accessible_rows.h"
#include "runtime/https_json.h"
#include "runtime/roblox_universe.h"
#include "runtime/launcher.h"
#include "runtime/place_cache.h"
#include "runtime/place_metadata.h"
#include "runtime/server_history.h"
#include "runtime/server_status.h"
#include "ui/alert_dialog.h"
#include "ui/launcher_model.h"
#include "ui/settings_model.h"

namespace melon::ui {

using namespace melon::ui;
namespace {

using melon::session::PastServer;

constexpr std::size_t kShelfSize = 3;
constexpr int kShelfArtHeight = 150;
// A custom picture is decoded no larger than this, whatever the file's size.
constexpr int kBannerPictureWidth = 1920;
constexpr int kBannerPictureHeight = 1080;
// Places looked up per start; the rest wait for the next one.
constexpr std::size_t kPlaceLookupsPerStart = 30;
constexpr std::size_t kIconBytesMaximum = 1024 * 1024;

struct Launcher {
  LauncherHost host;
  GtkWidget* roblox_version_label = nullptr;
  GtkWidget* melon_version_label = nullptr;
  // Home's banner, and its scene and picture layers.
  GtkWidget* banner = nullptr;
  GtkWidget* picture = nullptr;
  GtkWidget* version_slot = nullptr;
  GtkWidget* shelf = nullptr;
  GtkWidget* shelf_empty = nullptr;
  GtkWidget* servers = nullptr;
  GtkWidget* play = nullptr;
  GtkWidget* join_row = nullptr;
  GtkWidget* join_entry = nullptr;
  // Player counts fetched for the shelf's places, and the thread that does it.
  // Written on the main thread only; the fetch thread hands results
  // over through playing_landed.
  std::map<std::int64_t, std::uint64_t> playing;
  std::mutex playing_mutex;
  std::vector<std::pair<std::int64_t, std::uint64_t>> playing_landed;
  std::atomic<bool> playing_done{false};
  std::atomic<bool> cancel_playing{false};
  std::thread playing_fetcher;
  guint playing_timer = 0;
  bool game_starting = false;
  bool game_running = false;
  bool updating = false;
  bool filling = false;
  guint refresh_source = 0;
  // The tiles shown, so a refresh can update them in place and keep focus.
  // Place names and icons from the cache, and the thread that fills it.
  std::map<std::int64_t, melon::places::CachedPlace> places;
  std::map<std::int64_t, GdkTexture*> icons;
  // The Rejoin server check in flight; `checked_link` is read once it is done.
  std::thread checker;
  std::atomic<bool> cancel_check{false};
  std::atomic<bool> checked{false};
  std::string checked_link;
  guint check_timer = 0;
  std::thread fetcher;
  std::atomic<bool> cancel_fetch{false};
  std::atomic<bool> fetch_done{false};
  // Places the fetcher stored since the last tick; only they are redrawn.
  std::mutex landed_mutex;
  std::vector<std::int64_t> landed;
  guint fetch_timer = 0;
  // Each card and row shown, so arriving names and icons fill them in place
  // and keep keyboard focus.
  struct PlaceView {
    PastServer server;
    GtkWidget* art = nullptr;
    // The shelf card's overlay or the list's row.
    GtkWidget* holder = nullptr;
    // The shelf card's name; null for a row, whose title is the name.
    GtkWidget* name = nullptr;
    bool large = false;
    bool has_icon = false;
    std::string shown_name;
    // Shelf card's "N playing" pill; null for rows.
    GtkWidget* badge = nullptr;
  };
  std::vector<PlaceView> shelf_views;
  std::vector<PlaceView> server_views;
};

void RemoveChildren(GtkWidget* box) {
  if (GTK_IS_FLOW_BOX(box)) {
    gtk_flow_box_remove_all(GTK_FLOW_BOX(box));
    return;
  }
  while (GtkWidget* child = gtk_widget_get_first_child(box)) {
    gtk_box_remove(GTK_BOX(box), child);
  }
}

// Four equal tiles a line; a narrow window's breakpoint makes it two. Their
// labels ellipsize, so the row never forces the window wider.
GtkWidget* TileRow(int spacing) {
  GtkWidget* row = gtk_flow_box_new();
  gtk_flow_box_set_selection_mode(GTK_FLOW_BOX(row), GTK_SELECTION_NONE);
  gtk_flow_box_set_homogeneous(GTK_FLOW_BOX(row), TRUE);
  gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(row), 4);
  gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(row), 4);
  gtk_flow_box_set_column_spacing(GTK_FLOW_BOX(row), spacing);
  gtk_flow_box_set_row_spacing(GTK_FLOW_BOX(row), spacing);
  gtk_widget_add_css_class(row, "tile-row");
  return row;
}

void AddTile(GtkWidget* row, GtkWidget* tile) {
  gtk_flow_box_append(GTK_FLOW_BOX(row), tile);
  gtk_widget_set_focusable(gtk_widget_get_parent(tile), FALSE);
}

// The server with its place's name from the cache when the history has none.
PastServer Shown(const Launcher* launcher, PastServer server) {
  if (server.place_name.empty()) {
    const auto found = launcher->places.find(server.place_id);
    if (found != launcher->places.end()) server.place_name = found->second.name;
  }
  return server;
}

void LoadPlaces(Launcher* launcher, const std::vector<PastServer>& servers) {
  for (const PastServer& server : servers) {
    if (launcher->places.count(server.place_id) != 0) continue;
    if (auto cached = melon::places::ReadCachedPlace(launcher->host.place_cache,
                                                        server.place_id)) {
      launcher->places.emplace(server.place_id, std::move(*cached));
    }
  }
}

GdkTexture* PlaceIcon(Launcher* launcher, std::int64_t place_id) {
  if (const auto known = launcher->icons.find(place_id); known != launcher->icons.end()) {
    return known->second;
  }
  GdkTexture* texture = nullptr;
  const auto place = launcher->places.find(place_id);
  if (place != launcher->places.end() && !place->second.icon.empty()) {
    texture = gdk_texture_new_from_filename(place->second.icon.c_str(), nullptr);
  }
  launcher->icons.emplace(place_id, texture);
  return texture;
}

void ForgetPlace(Launcher* launcher, std::int64_t place_id) {
  if (const auto icon = launcher->icons.find(place_id); icon != launcher->icons.end()) {
    if (icon->second != nullptr) g_object_unref(icon->second);
    launcher->icons.erase(icon);
  }
  launcher->places.erase(place_id);
}

void ForgetPlaces(Launcher* launcher) {
  for (auto& [place, texture] : launcher->icons) {
    if (texture != nullptr) g_object_unref(texture);
  }
  launcher->icons.clear();
  launcher->places.clear();
}

GtkWidget* Label(const std::string& text, const char* css = nullptr,
                 float xalign = 0) {
  GtkWidget* label = gtk_label_new(text.c_str());
  gtk_label_set_xalign(GTK_LABEL(label), xalign);
  if (css != nullptr) gtk_widget_add_css_class(label, css);
  return label;
}

std::string Initials(const PastServer& server) {
  if (server.place_name.empty()) return {};
  std::string initials;
  bool word = true;
  for (const char c : server.place_name) {
    if (c == ' ' || c == '-' || c == '_') {
      word = true;
    } else if (word && initials.size() < 2 &&
               std::isalnum(static_cast<unsigned char>(c)) != 0) {
      initials += static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
      word = false;
    } else {
      word = false;
    }
  }
  return initials;
}

// The game's icon, or a coloured square with its initials until the icon is
// cached. Large art is a shelf card's; small art a list row's.
GtkWidget* ServerArt(Launcher* launcher, const PastServer& server, bool large) {
  GtkWidget* art = nullptr;
  if (GdkTexture* icon = PlaceIcon(launcher, server.place_id)) {
    GtkWidget* picture = gtk_picture_new_for_paintable(GDK_PAINTABLE(icon));
    gtk_picture_set_content_fit(GTK_PICTURE(picture), GTK_CONTENT_FIT_COVER);
    gtk_picture_set_can_shrink(GTK_PICTURE(picture), TRUE);
    // As an overlay the picture fills the art's size without setting it, and
    // the frame rounds its corners.
    GtkWidget* overlay = gtk_overlay_new();
    GtkWidget* space = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    gtk_widget_set_hexpand(space, TRUE);
    gtk_widget_set_vexpand(space, TRUE);
    gtk_overlay_set_child(GTK_OVERLAY(overlay), space);
    gtk_overlay_add_overlay(GTK_OVERLAY(overlay), picture);
    GtkWidget* frame = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    gtk_widget_add_css_class(frame, large ? "server-art" : "server-art-small");
    gtk_widget_set_overflow(frame, GTK_OVERFLOW_HIDDEN);
    gtk_box_append(GTK_BOX(frame), overlay);
    // Set explicitly so the spacer's expand doesn't widen a list row's icon.
    gtk_widget_set_hexpand(frame, large);
    gtk_widget_set_vexpand(frame, FALSE);
    if (!large) {
      gtk_widget_set_size_request(frame, 36, 36);
      gtk_widget_set_halign(frame, GTK_ALIGN_START);
    }
    art = frame;
  } else {
    const std::string initials = Initials(server);
    art = initials.empty() ? gtk_image_new_from_icon_name("melon-game-symbolic")
                           : gtk_label_new(initials.c_str());
    if (initials.empty()) {
      gtk_image_set_pixel_size(GTK_IMAGE(art), large ? 40 : 18);
    }
    gtk_widget_add_css_class(art, large ? "server-art" : "server-art-small");
    const std::string tint =
        "tint-" + std::to_string(static_cast<unsigned long long>(server.place_id) % 6);
    gtk_widget_add_css_class(art, tint.c_str());
  }
  if (large) {
    gtk_widget_set_size_request(art, -1, kShelfArtHeight);
  } else {
    gtk_widget_set_valign(art, GTK_ALIGN_CENTER);
  }
  return art;
}

std::string PlayedTime(std::int64_t played) {
  const std::time_t time = static_cast<std::time_t>(played);
  std::tm local{};
  localtime_r(&time, &local);
  char am_pm[8] = {};
  std::strftime(am_pm, sizeof(am_pm), "%p", &local);
  char text[32] = {};
  std::strftime(text, sizeof(text), am_pm[0] != '\0' ? "%I:%M %p" : "%H:%M",
                &local);
  std::string shown = text;
  if (am_pm[0] != '\0' && shown.front() == '0') shown.erase(0, 1);
  return shown;
}

void Launch(Launcher* launcher, const std::string& link) {
  // A join while the game is open goes to it; only Play has nothing to send.
  if ((launcher->game_starting || launcher->game_running) && link.empty()) return;
  launcher->host.launch(link);
}

gboolean OnCheckTick(gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  if (!launcher->checked) return G_SOURCE_CONTINUE;
  launcher->checker.join();
  launcher->check_timer = 0;
  // Launching may close the window, and the launcher with it.
  const std::string link = std::move(launcher->checked_link);
  Launch(launcher, link);
  return G_SOURCE_REMOVE;
}

void Rejoin(Launcher* launcher, const PastServer& server) {
  if (!melon::session::NeedsServerCheck(server) ||
      launcher->host.value(kCheckServersKey) == "false") {
    Launch(launcher, melon::session::RejoinLink(server));
    return;
  }
  if (launcher->checker.joinable()) return;
  launcher->host.toast("Checking the server\u2026");
  launcher->checked = false;
  launcher->checker = std::thread([launcher, server] {
    launcher->checked_link =
        melon::session::RejoinAfterCheck(server, &launcher->cancel_check);
    launcher->checked = true;
  });
  launcher->check_timer = g_timeout_add(50, OnCheckTick, launcher);
}

void OnRejoin(GtkButton* button, gpointer launcher) {
  Rejoin(static_cast<Launcher*>(launcher),
         *static_cast<const PastServer*>(g_object_get_data(G_OBJECT(button), "server")));
}

GtkWidget* RejoinButton(Launcher* launcher, const PastServer& server,
                        bool compact) {
  GtkWidget* button =
      compact ? gtk_button_new_from_icon_name("melon-play-symbolic")
              : gtk_button_new_with_label("Rejoin");
  if (compact) {
    gtk_widget_add_css_class(button, "circular");
    gtk_widget_set_tooltip_text(button, "Rejoin");
  }
  gtk_widget_set_valign(button, GTK_ALIGN_CENTER);
  g_object_set_data_full(
      G_OBJECT(button), "server", new PastServer(server),
      [](gpointer data) { delete static_cast<PastServer*>(data); });
  SetAccessibleLabel(button, "Rejoin " + ServerName(server));
  g_signal_connect(button, "clicked", G_CALLBACK(OnRejoin), launcher);
  return button;
}

void OnCopyLink(GtkButton* button, gpointer user_data) {
  gdk_clipboard_set_text(
      gtk_widget_get_clipboard(GTK_WIDGET(button)),
      static_cast<const char*>(g_object_get_data(G_OBJECT(button), "link")));
  static_cast<Launcher*>(user_data)->host.toast("Copied the server link");
}

GtkWidget* CopyLinkButton(Launcher* launcher, const PastServer& server,
                          const std::string& link) {
  GtkWidget* button = gtk_button_new_from_icon_name("melon-copy-symbolic");
  gtk_widget_add_css_class(button, "flat");
  gtk_widget_set_valign(button, GTK_ALIGN_CENTER);
  gtk_widget_set_tooltip_text(button, "Copy server link");
  SetAccessibleLabel(button, "Copy the link to " + ServerName(server));
  g_object_set_data_full(G_OBJECT(button), "link", g_strdup(link.c_str()), g_free);
  g_signal_connect(button, "clicked", G_CALLBACK(OnCopyLink), launcher);
  return button;
}

void OnCardReleased(GtkGestureClick* click, int presses, double x, double y, gpointer rejoin) {
  // A double click is one join.
  if (presses > 1) return;
  GtkWidget* card = gtk_event_controller_get_widget(GTK_EVENT_CONTROLLER(click));
  if (gtk_widget_contains(card, x, y)) g_signal_emit_by_name(rejoin, "clicked");
}

// `rejoin` claims a click on itself, so one click never joins twice.
void ClickCardToRejoin(GtkWidget* card, GtkWidget* rejoin) {
  GtkGesture* click = gtk_gesture_click_new();
  gtk_gesture_single_set_button(GTK_GESTURE_SINGLE(click), GDK_BUTTON_PRIMARY);
  g_signal_connect(click, "released", G_CALLBACK(OnCardReleased), rejoin);
  gtk_widget_add_controller(card, GTK_EVENT_CONTROLLER(click));
  gtk_widget_set_cursor_from_name(card, "pointer");
}

const Setting* SettingOf(gpointer object) {
  return static_cast<const Setting*>(g_object_get_data(G_OBJECT(object), "setting"));
}

gboolean OnRefreshIdle(gpointer user_data);

// A dropdown's choices for `value`, with the one it shows in `selected`.
// Sets a shown tile to the saved value. False when its dropdown's choices
// changed, which needs a new tile.
;

std::string UpdatedDateText(const std::filesystem::path& data_root) {
  if (data_root.empty()) return {};
  std::ifstream input(data_root / "current.json");
  if (!input) return {};
  const nlohmann::json doc = nlohmann::json::parse(input, nullptr, false);
  if (doc.is_discarded() || !doc.is_object()) return {};
  const auto found = doc.find("activated_at_epoch");
  if (found == doc.end() || !found->is_number()) return {};
  const std::int64_t epoch = found->get<std::int64_t>();
  if (epoch <= 0) return {};
  const std::time_t raw = static_cast<std::time_t>(epoch);
  std::tm local{};
  if (localtime_r(&raw, &local) == nullptr) return {};
  char buffer[32] = {};
  if (std::strftime(buffer, sizeof(buffer), "%d %b %Y", &local) == 0) return {};
  std::string text = buffer;
  if (text.size() >= 2 && text[0] == '0') text.erase(0, 1);
  return text;
}

void FillStatus(Launcher* launcher) {
  if (launcher->roblox_version_label != nullptr) {
    std::string text = launcher->host.roblox_version.empty()
                            ? "Roblox not downloaded"
                            : "Roblox " + launcher->host.roblox_version;
    if (!launcher->host.roblox_version.empty()) {
      const std::string updated = UpdatedDateText(launcher->host.data_root);
      if (!updated.empty()) text += "  \u00b7  updated " + updated;
    }
    gtk_label_set_text(GTK_LABEL(launcher->roblox_version_label), text.c_str());
  }
}

GtkWidget* ShelfEmpty() {
  GtkWidget* empty = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
  gtk_widget_add_css_class(empty, "shelf-empty");
  GtkWidget* icon = gtk_image_new_from_icon_name("melon-history-symbolic");
  gtk_image_set_pixel_size(GTK_IMAGE(icon), 40);
  gtk_widget_add_css_class(icon, "dim-label");
  gtk_widget_set_margin_bottom(icon, 6);
  GtkWidget* title = Label("No servers yet", "heading");
  GtkWidget* hint = Label("Servers you join show up here, so you can go back to them.");
  gtk_widget_add_css_class(hint, "dim-label");
  gtk_label_set_wrap(GTK_LABEL(hint), TRUE);
  gtk_label_set_justify(GTK_LABEL(hint), GTK_JUSTIFY_CENTER);
  for (GtkWidget* part : {icon, title, hint}) {
    gtk_widget_set_halign(part, GTK_ALIGN_CENTER);
    gtk_box_append(GTK_BOX(empty), part);
  }
  return empty;
}

void FillShelf(Launcher* launcher) {
  if (launcher->shelf == nullptr) return;
  RemoveChildren(launcher->shelf);
  launcher->shelf_views.clear();
  const std::vector<PastServer> history =
      melon::session::ReadServerHistory(launcher->host.servers_file);
  LoadPlaces(launcher, history);
  const std::vector<PastServer> recent = RecentServers(history, kShelfSize);
  gtk_widget_set_visible(launcher->shelf_empty, recent.empty());
  gtk_widget_set_visible(launcher->shelf, !recent.empty());
  const std::time_t now = std::time(nullptr);
  for (const PastServer& listed : recent) {
    const PastServer server = Shown(launcher, listed);
    GtkWidget* card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
    gtk_widget_add_css_class(card, "jump-card");
    AddTile(launcher->shelf, card);
    GtkWidget* overlay = gtk_overlay_new();
    GtkWidget* art = ServerArt(launcher, server, true);
    gtk_overlay_set_child(GTK_OVERLAY(overlay), art);
    GtkWidget* badge = Label("", "playing-pill");
    gtk_widget_set_halign(badge, GTK_ALIGN_START);
    gtk_widget_set_valign(badge, GTK_ALIGN_END);
    gtk_widget_set_margin_start(badge, 10);
    gtk_widget_set_margin_bottom(badge, 10);
    const auto playing = launcher->playing.find(server.place_id);
    if (playing != launcher->playing.end()) {
      gtk_label_set_text(GTK_LABEL(badge),
                          (std::to_string(playing->second) + " playing").c_str());
      gtk_widget_set_visible(badge, TRUE);
    } else {
      gtk_widget_set_visible(badge, FALSE);
    }
    gtk_overlay_add_overlay(GTK_OVERLAY(overlay), badge);
    gtk_box_append(GTK_BOX(card), overlay);

    GtkWidget* row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    GtkWidget* text = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
    gtk_widget_set_hexpand(text, TRUE);
    GtkWidget* name = Label(ServerName(server), "jump-card-title");
    gtk_label_set_ellipsize(GTK_LABEL(name), PANGO_ELLIPSIZE_END);
    gtk_widget_set_tooltip_text(name, ServerName(server).c_str());
    GtkWidget* when = Label(PlayedAgo(server.last_played, now), "jump-card-sub");
    gtk_label_set_ellipsize(GTK_LABEL(when), PANGO_ELLIPSIZE_END);
    gtk_box_append(GTK_BOX(text), name);
    gtk_box_append(GTK_BOX(text), when);
    gtk_box_append(GTK_BOX(row), text);
    GtkWidget* rejoin = RejoinButton(launcher, server, true);
    gtk_box_append(GTK_BOX(row), rejoin);
    gtk_box_append(GTK_BOX(card), row);
    ClickCardToRejoin(card, rejoin);
    Launcher::PlaceView view;
    view.server = listed;
    view.art = art;
    view.holder = overlay;
    view.name = name;
    view.large = true;
    view.has_icon = launcher->icons[server.place_id] != nullptr;
    view.shown_name = ServerName(server);
    view.badge = badge;
    launcher->shelf_views.push_back(std::move(view));
  }
}

void FillHome(Launcher* launcher) {
  launcher->filling = true;
  FillStatus(launcher);
  FillShelf(launcher);
  launcher->filling = false;
}

void StartPlaceLookups(Launcher* launcher);
void StartPlayingLookups(Launcher* launcher);

void OnHomeMapped(GtkWidget*, gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  FillHome(launcher);
  StartPlaceLookups(launcher);
  StartPlayingLookups(launcher);
}

void OnAllServers(GtkButton*, gpointer user_data) {
  static_cast<Launcher*>(user_data)->host.open_page("servers");
}

// The page's width and margins, the same on every launcher and settings page.
GtkWidget* Clamped(GtkWidget* content) {
  gtk_widget_add_css_class(content, "launcher-page");
  gtk_widget_set_margin_top(content, kPageMarginTop);
  gtk_widget_set_margin_bottom(content, kPageMarginTop);
  gtk_widget_set_margin_start(content, kPageMargin);
  gtk_widget_set_margin_end(content, kPageMargin);
  GtkWidget* clamp = adw_clamp_new();
  adw_clamp_set_maximum_size(ADW_CLAMP(clamp), kPageMaxWidth);
  adw_clamp_set_tightening_threshold(ADW_CLAMP(clamp), kPageMaxWidth);
  adw_clamp_set_child(ADW_CLAMP(clamp), content);
  return clamp;
}

GtkWidget* Scrolled(GtkWidget* child) {
  GtkWidget* scrolled = gtk_scrolled_window_new();
  gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(scrolled), GTK_POLICY_NEVER,
                                 GTK_POLICY_AUTOMATIC);
  gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scrolled), child);
  return scrolled;
}

// Full width and under the window's header bar, which Home makes clear.
void OnPlay(GtkButton*, gpointer user_data);
void OnJoin(GtkWidget* source, gpointer user_data);

void OnJoinClicked(GtkButton*, gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  if (launcher->join_row == nullptr) return;
  const bool show = !gtk_widget_get_visible(launcher->join_row);
  gtk_widget_set_visible(launcher->join_row, show);
  if (show && launcher->join_entry != nullptr) {
    gtk_widget_grab_focus(launcher->join_entry);
  }
}

GtkWidget* BuildPlayButton(Launcher* launcher) {
  GtkWidget* play = gtk_button_new();
  GtkWidget* content = adw_button_content_new();
  adw_button_content_set_icon_name(ADW_BUTTON_CONTENT(content),
                                   "melon-play-symbolic");
  adw_button_content_set_label(ADW_BUTTON_CONTENT(content), "Play");
  gtk_button_set_child(GTK_BUTTON(play), content);
  gtk_widget_add_css_class(play, "play-pill");
  gtk_widget_set_valign(play, GTK_ALIGN_CENTER);
  g_signal_connect(play, "clicked", G_CALLBACK(OnPlay), launcher);
  launcher->play = play;
  return play;
}

GtkWidget* BuildJoinButton(Launcher* launcher) {
  GtkWidget* join = gtk_button_new();
  GtkWidget* content = adw_button_content_new();
  adw_button_content_set_icon_name(ADW_BUTTON_CONTENT(content),
                                   "melon-link-symbolic");
  adw_button_content_set_label(ADW_BUTTON_CONTENT(content), "Join");
  gtk_button_set_child(GTK_BUTTON(join), content);
  gtk_widget_add_css_class(join, "join-pill");
  gtk_widget_set_valign(join, GTK_ALIGN_CENTER);
  g_signal_connect(join, "clicked", G_CALLBACK(OnJoinClicked), launcher);
  return join;
}

GtkWidget* BuildBanner(Launcher* launcher) {
  GtkWidget* banner = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
  launcher->banner = banner;
  gtk_widget_add_css_class(banner, "home-banner");
  gtk_widget_set_overflow(banner, GTK_OVERFLOW_HIDDEN);

  GtkWidget* content = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
  gtk_widget_add_css_class(content, "home-content");
  gtk_widget_set_margin_start(content, kPageMargin + 24);
  gtk_widget_set_margin_end(content, kPageMargin + 24);
  gtk_widget_set_margin_top(content, 28);
  gtk_widget_set_margin_bottom(content, 10);

  GtkWidget* hero = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 18);
  gtk_widget_add_css_class(hero, "home-hero");

  GtkWidget* words = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
  gtk_widget_set_hexpand(words, TRUE);
  gtk_widget_set_valign(words, GTK_ALIGN_CENTER);
  gtk_box_append(GTK_BOX(words), Label("Melon", "home-wordmark"));

  GtkWidget* version_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
  gtk_widget_add_css_class(version_row, "hero-version-row");
  GtkWidget* stable = Label("Stable", "hero-stable");
  gtk_widget_set_valign(stable, GTK_ALIGN_CENTER);
  gtk_box_append(GTK_BOX(version_row), stable);
  launcher->version_slot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
  gtk_widget_set_valign(launcher->version_slot, GTK_ALIGN_CENTER);
  gtk_box_append(GTK_BOX(version_row), launcher->version_slot);
  gtk_box_append(GTK_BOX(words), version_row);

  launcher->roblox_version_label = Label("Roblox not downloaded", "hero-roblox");
  gtk_label_set_ellipsize(GTK_LABEL(launcher->roblox_version_label),
                          PANGO_ELLIPSIZE_END);
  gtk_box_append(GTK_BOX(words), launcher->roblox_version_label);

  gtk_box_append(GTK_BOX(hero), words);

  if (GtkWidget* logo = launcher->host.logo ? launcher->host.logo(260)
                                             : nullptr) {
    gtk_widget_add_css_class(logo, "hero-logo");
    gtk_widget_set_halign(logo, GTK_ALIGN_CENTER);
    gtk_widget_set_valign(logo, GTK_ALIGN_CENTER);
    gtk_widget_set_hexpand(logo, FALSE);
    gtk_box_append(GTK_BOX(hero), logo);
  }

  gtk_box_append(GTK_BOX(content), hero);
  gtk_box_append(GTK_BOX(banner), content);
  return banner;
}

GtkWidget* BuildHome(Launcher* launcher) {
  GtkWidget* page = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
  gtk_box_append(GTK_BOX(page), BuildBanner(launcher));

  GtkWidget* content = gtk_box_new(GTK_ORIENTATION_VERTICAL, 14);
  gtk_widget_add_css_class(content, "jump-section");
  gtk_widget_set_margin_start(content, kPageMargin + 24);
  gtk_widget_set_margin_end(content, kPageMargin + 24);
  gtk_widget_set_margin_top(content, 10);
  gtk_widget_set_margin_bottom(content, 20);
  GtkWidget* heading = Label("Jump back in", "jump-title");
  gtk_widget_set_halign(heading, GTK_ALIGN_START);
  gtk_box_append(GTK_BOX(content), heading);

  launcher->shelf = TileRow(16);
  gtk_flow_box_set_min_children_per_line(GTK_FLOW_BOX(launcher->shelf), 3);
  gtk_flow_box_set_max_children_per_line(GTK_FLOW_BOX(launcher->shelf), 3);
  gtk_box_append(GTK_BOX(content), launcher->shelf);

  launcher->shelf_empty = ShelfEmpty();
  gtk_box_append(GTK_BOX(content), launcher->shelf_empty);

  GtkWidget* buttons = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
  gtk_widget_add_css_class(buttons, "hero-buttons");
  gtk_box_append(GTK_BOX(buttons), BuildPlayButton(launcher));
  gtk_box_append(GTK_BOX(buttons), BuildJoinButton(launcher));
  gtk_box_append(GTK_BOX(content), buttons);

  GtkWidget* join_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
  gtk_widget_add_css_class(join_row, "hero-join-row");
  GtkWidget* entry = gtk_entry_new();
  gtk_entry_set_placeholder_text(GTK_ENTRY(entry),
                                 "Paste a Roblox link or place ID");
  gtk_widget_set_hexpand(entry, TRUE);
  SetAccessibleLabel(entry, "Join a game");
  GtkWidget* go = gtk_button_new_with_label("Join");
  gtk_widget_add_css_class(go, "join-pill");
  g_object_set_data(G_OBJECT(entry), "entry", entry);
  g_object_set_data(G_OBJECT(go), "entry", entry);
  g_signal_connect(entry, "activate", G_CALLBACK(OnJoin), launcher);
  g_signal_connect(go, "clicked", G_CALLBACK(OnJoin), launcher);
  gtk_box_append(GTK_BOX(join_row), entry);
  gtk_box_append(GTK_BOX(join_row), go);
  gtk_widget_set_visible(join_row, FALSE);
  launcher->join_row = join_row;
  launcher->join_entry = entry;
  gtk_box_append(GTK_BOX(content), join_row);

  gtk_box_append(GTK_BOX(page), content);

  GtkWidget* below = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
  gtk_widget_set_vexpand(below, TRUE);
  gtk_box_append(GTK_BOX(page), below);

  GtkWidget* scrolled = Scrolled(page);
  g_signal_connect(scrolled, "map", G_CALLBACK(OnHomeMapped), launcher);
  return scrolled;
}

void FillServers(Launcher* launcher);

void OnClearResponse(AdwAlertDialog*, const char* response, gpointer user_data) {
  if (g_strcmp0(response, "clear") != 0) return;
  auto* launcher = static_cast<Launcher*>(user_data);
  std::string error;
  if (!melon::session::UpdateServerHistory(
          launcher->host.servers_file,
          [](melon::session::ServerList& list) { list.clear(); }, &error)) {
    launcher->host.toast(error.empty() ? "Could not clear the history" : error);
    return;
  }
  FillServers(launcher);
  launcher->host.toast("Cleared the server history");
}

void OnClearClicked(GtkButton* button, gpointer user_data) {
  AdwDialog* question = NewAlertDialog(
      "Clear server history?",
      "Melon forgets every server in the list, with the codes of private "
      "servers.",
      "cancel", "Cancel", "clear", "Clear", ADW_RESPONSE_DESTRUCTIVE, "cancel");
  g_signal_connect(question, "response", G_CALLBACK(OnClearResponse), user_data);
  adw_dialog_present(question, GTK_WIDGET(button));
}

void FillServers(Launcher* launcher) {
  RemoveChildren(launcher->servers);
  launcher->server_views.clear();
  std::vector<PastServer> history =
      melon::session::ReadServerHistory(launcher->host.servers_file);
  LoadPlaces(launcher, history);
  const std::vector<ServerDay> days = GroupServersByDay(history, std::time(nullptr));
  if (days.empty()) {
    const bool off = launcher->host.value("launcher.server_history") == "0";
    GtkWidget* empty = adw_status_page_new();
    adw_status_page_set_icon_name(ADW_STATUS_PAGE(empty), "melon-servers-symbolic");
    adw_status_page_set_title(ADW_STATUS_PAGE(empty),
                              off ? "Server history is off" : "No servers yet");
    adw_status_page_set_description(
        ADW_STATUS_PAGE(empty),
        off ? "Turn it on in Advanced to keep the servers you join."
            : "Servers you join are listed here, so you can go back to them.");
    gtk_widget_add_css_class(empty, "compact");
    gtk_box_append(GTK_BOX(launcher->servers), empty);
    return;
  }
  for (const ServerDay& day : days) {
    GtkWidget* group = adw_preferences_group_new();
    adw_preferences_group_set_title(ADW_PREFERENCES_GROUP(group), day.label.c_str());
    for (const PastServer& listed : day.servers) {
      const PastServer server = Shown(launcher, listed);
      GtkWidget* row = adw_action_row_new();
      adw_preferences_row_set_use_markup(ADW_PREFERENCES_ROW(row), FALSE);
      adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row), ServerName(server).c_str());
      const std::string subtitle =
          ServerKind(server) + " · " + PlayedTime(server.last_played);
      adw_action_row_set_subtitle(ADW_ACTION_ROW(row), subtitle.c_str());
      GtkWidget* art = ServerArt(launcher, server, false);
      adw_action_row_add_prefix(ADW_ACTION_ROW(row), art);
      launcher->server_views.push_back({listed, art, row, nullptr, false,
                                        launcher->icons[server.place_id] != nullptr,
                                        ServerName(server)});
      if (const std::string link = melon::session::InviteLink(server); !link.empty()) {
        adw_action_row_add_suffix(ADW_ACTION_ROW(row), CopyLinkButton(launcher, server, link));
      }
      GtkWidget* rejoin = RejoinButton(launcher, server, false);
      adw_action_row_add_suffix(ADW_ACTION_ROW(row), rejoin);
      adw_action_row_set_activatable_widget(ADW_ACTION_ROW(row), rejoin);
      adw_preferences_group_add(ADW_PREFERENCES_GROUP(group), row);
    }
    gtk_box_append(GTK_BOX(launcher->servers), group);
  }
}

// Fills in `changed` places' names and icons; never replaces a focusable widget.
void UpdatePlaceViews(Launcher* launcher, std::vector<Launcher::PlaceView>* views,
                      const std::set<std::int64_t>& changed) {
  for (Launcher::PlaceView& view : *views) {
    if (changed.count(view.server.place_id) == 0) continue;
    LoadPlaces(launcher, {view.server});
    const PastServer server = Shown(launcher, view.server);
    const std::string name = ServerName(server);
    if (name != view.shown_name) {
      view.shown_name = name;
      if (view.name != nullptr) {
        gtk_label_set_text(GTK_LABEL(view.name), name.c_str());
        gtk_widget_set_tooltip_text(view.name, name.c_str());
      } else {
        adw_preferences_row_set_title(ADW_PREFERENCES_ROW(view.holder), name.c_str());
      }
    }
    // Rebuilt whenever there is an icon: a landed place's file may be new.
    const bool has_icon = PlaceIcon(launcher, server.place_id) != nullptr;
    if (!has_icon && !view.has_icon) continue;
    view.has_icon = has_icon;
    GtkWidget* art = ServerArt(launcher, server, view.large);
    if (view.large) {
      gtk_overlay_set_child(GTK_OVERLAY(view.holder), art);
    } else {
      adw_action_row_remove(ADW_ACTION_ROW(view.holder), view.art);
      adw_action_row_add_prefix(ADW_ACTION_ROW(view.holder), art);
    }
    view.art = art;
  }
}

gboolean OnLookupTick(gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  // Read before taking the list: once done, nothing more lands after it.
  const bool done = launcher->fetch_done.load();
  std::vector<std::int64_t> landed;
  {
    std::lock_guard<std::mutex> lock(launcher->landed_mutex);
    landed.swap(launcher->landed);
  }
  if (!landed.empty()) {
    const std::set<std::int64_t> changed(landed.begin(), landed.end());
    for (const std::int64_t place : changed) ForgetPlace(launcher, place);
    UpdatePlaceViews(launcher, &launcher->shelf_views, changed);
    UpdatePlaceViews(launcher, &launcher->server_views, changed);
  }
  if (done) {
    launcher->fetch_timer = 0;
    return G_SOURCE_REMOVE;
  }
  return G_SOURCE_CONTINUE;
}

// Looks up the names and icons the cache lacks on one thread, newest servers
// first. The cards are redrawn from the cache on the main loop as they land.
void StartPlaceLookups(Launcher* launcher) {
  if (launcher->fetcher.joinable() || launcher->host.place_cache.empty()) return;
  const std::int64_t now = std::time(nullptr);
  std::vector<std::int64_t> wanted;
  std::set<std::int64_t> seen;
  for (const PastServer& server :
       melon::session::ReadServerHistory(launcher->host.servers_file)) {
    // Home and Servers list no others, so their places need no lookup.
    if (server.place_id <= 0 || !melon::session::CanRejoin(server) ||
        !seen.insert(server.place_id).second) {
      continue;
    }
    if (!melon::places::NeedsRefresh(
            melon::places::ReadCachedPlace(launcher->host.place_cache,
                                              server.place_id),
            now)) {
      continue;
    }
    wanted.push_back(server.place_id);
    if (wanted.size() == kPlaceLookupsPerStart) break;
  }
  if (wanted.empty()) return;
  const std::filesystem::path dir = launcher->host.place_cache;
  launcher->fetcher = std::thread([launcher, wanted, dir] {
    const auto started = std::chrono::steady_clock::now();
    std::atomic<bool>* cancel = &launcher->cancel_fetch;
    unsigned looked_up = 0;
    unsigned named = 0;
    for (const std::int64_t place : wanted) {
      const melon::places::PlaceMetadata found =
          melon::places::ResolvePlaceMetadata(place, cancel, "256x256");
      std::string icon;
      if (!cancel->load() && !found.icon_url.empty()) {
        icon = melon::runtime::GetHttpsBytes(found.icon_url, kIconBytesMaximum, cancel)
                   .value_or("");
      }
      if (cancel->load()) break;
      std::string error;
      if (!melon::places::StoreCachedPlace(dir, place, found.name, icon,
                                              std::time(nullptr), &error)) {
        std::cerr << "  [launcher] place " << place << ": " << error << '\n';
      }
      if (!found.name.empty()) ++named;
      ++looked_up;
      std::lock_guard<std::mutex> lock(launcher->landed_mutex);
      launcher->landed.push_back(place);
    }
    const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - started);
    std::cerr << "  [launcher] looked up " << looked_up << " of "
              << wanted.size() << " places, " << named << " found, in "
              << elapsed.count() << " ms\n";
    launcher->fetch_done = true;
  });
  launcher->fetch_timer = g_timeout_add(300, OnLookupTick, launcher);
}

gboolean OnPlayingTick(gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  std::vector<std::pair<std::int64_t, std::uint64_t>> landed;
  {
    std::lock_guard<std::mutex> lock(launcher->playing_mutex);
    landed.swap(launcher->playing_landed);
  }
  for (const auto& [place_id, playing] : landed) {
    launcher->playing[place_id] = playing;
    for (Launcher::PlaceView& view : launcher->shelf_views) {
      if (view.server.place_id != place_id || view.badge == nullptr) continue;
      const std::string text = std::to_string(playing) + " playing";
      gtk_label_set_text(GTK_LABEL(view.badge), text.c_str());
      gtk_widget_set_visible(view.badge, TRUE);
    }
  }
  if (launcher->playing_done.load()) {
    launcher->playing_timer = 0;
    return G_SOURCE_REMOVE;
  }
  return G_SOURCE_CONTINUE;
}

// Live player counts for the shelf's places, so the cards can show
// "N playing". Best effort: a failed lookup leaves the pill hidden.
void StartPlayingLookups(Launcher* launcher) {
  if (launcher->playing_fetcher.joinable()) return;
  const std::vector<PastServer> history =
      melon::session::ReadServerHistory(launcher->host.servers_file);
  std::vector<std::int64_t> wanted;
  for (const PastServer& server : RecentServers(history, kShelfSize)) {
    if (server.place_id > 0 &&
        std::find(wanted.begin(), wanted.end(), server.place_id) ==
            wanted.end()) {
      wanted.push_back(server.place_id);
    }
  }
  if (wanted.empty()) return;
  launcher->playing_done.store(false);
  launcher->cancel_playing.store(false);
  launcher->playing_fetcher = std::thread([launcher, wanted] {
    for (const std::int64_t place_id : wanted) {
      if (launcher->cancel_playing.load()) break;
      const std::optional<std::int64_t> universe =
          melon::runtime::LookUpUniverseId(place_id, &launcher->cancel_playing);
      if (!universe.has_value()) continue;
      const auto game = melon::runtime::GetHttpsJson(
          "https://games.roblox.com/v1/games?universeIds=" +
              std::to_string(*universe),
          &launcher->cancel_playing);
      if (!game.has_value() || !game->is_object()) continue;
      const auto data = game->find("data");
      if (data == game->end() || !data->is_array() || data->empty()) continue;
      const auto playing = (*data)[0].find("playing");
      if (playing == (*data)[0].end() || !playing->is_number_unsigned()) {
        continue;
      }
      std::lock_guard<std::mutex> lock(launcher->playing_mutex);
      launcher->playing_landed.emplace_back(place_id,
                                            playing->get<std::uint64_t>());
    }
    launcher->playing_done.store(true);
  });
  launcher->playing_timer = g_timeout_add(200, OnPlayingTick, launcher);
}

void OnServersMapped(GtkWidget*, gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  FillServers(launcher);
  StartPlaceLookups(launcher);
}

void OnJoin(GtkWidget* source, gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  auto* entry = GTK_EDITABLE(g_object_get_data(G_OBJECT(source), "entry"));
  std::string error;
  const std::optional<std::string> link =
      melon::launcher::JoinLinkFromInput(gtk_editable_get_text(entry), &error);
  if (!link) {
    launcher->host.toast(error);
    return;
  }
  Launch(launcher, *link);
}

GtkWidget* BuildServers(Launcher* launcher) {
  GtkWidget* content = gtk_box_new(GTK_ORIENTATION_VERTICAL, 22);

  GtkWidget* join = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
  gtk_widget_add_css_class(join, "card");
  gtk_widget_add_css_class(join, "join-card");
  GtkWidget* entry = gtk_entry_new();
  gtk_entry_set_placeholder_text(GTK_ENTRY(entry),
                                 "Join a game by ID or roblox.com link");
  gtk_widget_set_hexpand(entry, TRUE);
  SetAccessibleLabel(entry, "Join a game");
  GtkWidget* join_button = gtk_button_new_with_label("Join");
  g_object_set_data(G_OBJECT(entry), "entry", entry);
  g_object_set_data(G_OBJECT(join_button), "entry", entry);
  g_signal_connect(entry, "activate", G_CALLBACK(OnJoin), launcher);
  g_signal_connect(join_button, "clicked", G_CALLBACK(OnJoin), launcher);
  gtk_box_append(GTK_BOX(join), entry);
  gtk_box_append(GTK_BOX(join), join_button);
  gtk_box_append(GTK_BOX(content), join);

  GtkWidget* header = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
  GtkWidget* about = Label("Rejoin takes you back to the same server while it "
                           "is still running.");
  gtk_label_set_wrap(GTK_LABEL(about), TRUE);
  gtk_widget_add_css_class(about, "dim-label");
  gtk_widget_set_hexpand(about, TRUE);
  GtkWidget* clear = gtk_button_new_with_label("Clear history");
  gtk_widget_add_css_class(clear, "flat");
  g_signal_connect(clear, "clicked", G_CALLBACK(OnClearClicked), launcher);
  gtk_box_append(GTK_BOX(header), about);
  gtk_box_append(GTK_BOX(header), clear);
  gtk_box_append(GTK_BOX(content), header);

  launcher->servers = gtk_box_new(GTK_ORIENTATION_VERTICAL, 22);
  gtk_box_append(GTK_BOX(content), launcher->servers);

  GtkWidget* page = Scrolled(Clamped(content));
  g_signal_connect(page, "map", G_CALLBACK(OnServersMapped), launcher);
  return page;
}

void OnPlay(GtkButton*, gpointer user_data) {
  Launch(static_cast<Launcher*>(user_data), "");
}

std::string Env(const char* name) {
  const char* value = std::getenv(name);
  return value != nullptr ? value : "";
}





// Why Play is grayed, or null.
const char* PlayBlocked(const Launcher& launcher) {
  if (launcher.game_starting) return "Roblox is starting";
  if (launcher.game_running) return "Melon is already running";
  return launcher.updating ? "Roblox is updating" : nullptr;
}

// Asked on hover, so it follows a runtime starting or stopping. GTK asks again
// on every pointer move; the check scans /proc, so reuse it for a second.


gboolean OnRefreshIdle(gpointer user_data) {
  auto* launcher = static_cast<Launcher*>(user_data);
  launcher->refresh_source = 0;
  launcher->filling = true;
  launcher->filling = false;
  return G_SOURCE_REMOVE;
}

}  // namespace

LauncherPages BuildLauncherPages(LauncherHost host) {
  auto* launcher = new Launcher;
  launcher->host = std::move(host);
  LauncherPages pages;
  pages.home = BuildHome(launcher);
  pages.version_slot = launcher->version_slot;
  // The shelf keeps its three a line: two would leave one card alone.
  pages.tile_rows = {launcher->shelf};
  launcher->filling = true;
  launcher->filling = false;
  // The home page lives as long as the window, so it owns the state.
  g_object_set_data_full(G_OBJECT(pages.home), "launcher", launcher,
                         [](gpointer data) {
                           auto* owned = static_cast<Launcher*>(data);
                           if (owned->refresh_source != 0) {
                             g_source_remove(owned->refresh_source);
                           }
                           // A check or lookup in flight stops within one poll.
                           owned->cancel_check = true;
                           if (owned->checker.joinable()) owned->checker.join();
                           if (owned->check_timer != 0) {
                             g_source_remove(owned->check_timer);
                           }
                           owned->cancel_fetch = true;
                           if (owned->fetcher.joinable()) owned->fetcher.join();
                           if (owned->fetch_timer != 0) {
                             g_source_remove(owned->fetch_timer);
                           }
                           owned->cancel_playing = true;
                           if (owned->playing_fetcher.joinable()) {
                             owned->playing_fetcher.join();
                           }
                           if (owned->playing_timer != 0) {
                             g_source_remove(owned->playing_timer);
                           }
                           ForgetPlaces(owned);
                           delete owned;
                         });
  pages.refresh = [launcher] {
    if (launcher->refresh_source == 0) {
      launcher->refresh_source = g_idle_add(OnRefreshIdle, launcher);
    }
  };
  const auto fill_play = [launcher] {
    const char* blocked = PlayBlocked(*launcher);
    gtk_widget_set_sensitive(launcher->play, blocked == nullptr);
    gtk_widget_set_tooltip_text(launcher->play, blocked);
  };
  pages.set_game_state = [launcher, fill_play](bool starting, bool running) {
    if (launcher->game_starting == starting && launcher->game_running == running) return;
    launcher->game_starting = starting;
    launcher->game_running = running;
    FillStatus(launcher);
    fill_play();
  };
  pages.refresh_history = [launcher, home = pages.home] {
    if (gtk_widget_get_mapped(home)) OnHomeMapped(home, launcher);
  };
  const auto last_server = [launcher] {
    return RecentServers(melon::session::ReadServerHistory(launcher->host.servers_file), 1);
  };
  pages.has_last_server = [last_server] { return !last_server().empty(); };
  pages.rejoin_last_server = [launcher, last_server] {
    const std::vector<PastServer> last = last_server();
    if (!last.empty()) Rejoin(launcher, last.front());
  };
  pages.last_server_link = [launcher] {
    return NewestInviteLink(
        melon::session::ReadServerHistory(launcher->host.servers_file));
  };
  pages.set_updating = [launcher, fill_play](bool updating) {
    launcher->updating = updating;
    fill_play();
  };
  pages.set_roblox_version = [launcher](const std::string& version) {
    launcher->host.roblox_version = version;
    if (!version.empty()) launcher->host.roblox_download_bytes = 0;
    FillStatus(launcher);
  };
  return pages;
}

}  // namespace melon::ui
