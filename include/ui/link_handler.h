#ifndef MELON_UI_LINK_HANDLER_H_
#define MELON_UI_LINK_HANDLER_H_

#include <filesystem>
#include <string_view>

#include "melon/status.h"

namespace melon::ui {

inline constexpr std::string_view kRobloxLinksKey = "roblox_links";
inline constexpr std::string_view kDesktopEntry =
    "io.github.dissering.Melon.desktop";

bool CanChangeLinkHandler();
bool OpensRobloxLinks(std::string_view desktop_entry = kDesktopEntry);
melon::Status SetOpensRobloxLinks(
    bool open, std::string_view desktop_entry = kDesktopEntry);

std::filesystem::path LinksAskedMarker(const std::filesystem::path& state_root);
bool ShouldAskAboutLinks(const std::filesystem::path& marker,
                         std::string_view desktop_entry = kDesktopEntry);
bool RememberLinksAsked(const std::filesystem::path& marker);

}

#endif
