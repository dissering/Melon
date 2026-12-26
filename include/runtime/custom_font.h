#ifndef MELON_RUNTIME_CUSTOM_FONT_H_
#define MELON_RUNTIME_CUSTOM_FONT_H_

#include <cstddef>
#include <filesystem>
#include <string>
#include <string_view>

namespace melon {
namespace runtime {

inline constexpr std::string_view kCustomFontAssetStem = "MelonCustomFont";

std::filesystem::path InstalledCustomFont(const std::filesystem::path& dir);

bool IsReplaceableRobloxFont(std::string_view file_name);

bool InstallCustomFont(const std::filesystem::path& font,
                       const std::filesystem::path& dir, std::string* error);

bool RemoveCustomFont(const std::filesystem::path& dir, std::string* error);

bool BuildCustomFontOverlay(const std::filesystem::path& font,
                            const std::filesystem::path& stock_fonts_dir,
                            const std::filesystem::path& out_dir,
                            std::size_t* replaced, std::string* error);

}
}

#endif
