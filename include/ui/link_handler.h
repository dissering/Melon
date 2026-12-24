// Whether the browser's Roblox links open Melon. Read from and written to
// the desktop's default apps, never config.yaml.
#ifndef MELON_UI_LINK_HANDLER_H_
#define MELON_UI_LINK_HANDLER_H_

#include <filesystem>
#include <string_view>

#include "melon/status.h"

namespace melon::ui {

inline constexpr std::string_view kRobloxLinksKey = "roblox_links";
inline constexpr std::string_view kDesktopEntry =
    "io.github.dissering.Melon.desktop";

// False in the Flatpak, whose defaults the desktop never reads.
bool CanChangeLinkHandler();
bool OpensRobloxLinks(std::string_view desktop_entry = kDesktopEntry);
// Off clears the user's choice, so the desktop's own default applies again.
melon::Status SetOpensRobloxLinks(
    bool open, std::string_view desktop_entry = kDesktopEntry);

// The switch is in Advanced, so the launcher asks once, on its first start.
std::filesystem::path LinksAskedMarker(const std::filesystem::path& state_root);
bool ShouldAskAboutLinks(const std::filesystem::path& marker,
                         std::string_view desktop_entry = kDesktopEntry);
bool RememberLinksAsked(const std::filesystem::path& marker);

}  // namespace melon::ui

#endif  // MELON_UI_LINK_HANDLER_H_
