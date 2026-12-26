#ifndef MELON_RUNTIME_ROBLOX_TEXT_FONT_RESOLVER_H_
#define MELON_RUNTIME_ROBLOX_TEXT_FONT_RESOLVER_H_

#include <cstdint>
#include <string>
#include <vector>

namespace melon {
namespace runtime {

struct RobloxTextFontSelection {
  std::string primary_file;
  std::vector<std::string> emoji_files;
  float size_scale = 0.795F;
  bool exact_mapping = false;
};

RobloxTextFontSelection ResolveRobloxTextFont(
    int32_t font, const std::string& asset_content_root,
    const std::vector<std::string>& overlay_dirs = {});
RobloxTextFontSelection ResolveRobloxTextFont(int32_t font);

}
}

#endif
