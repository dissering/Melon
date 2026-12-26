#ifndef MELON_RUNTIME_ASSET_OVERLAY_NAMES_H_
#define MELON_RUNTIME_ASSET_OVERLAY_NAMES_H_

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <string>
#include <string_view>
#include <vector>

namespace melon {
namespace runtime {

std::vector<std::string> OverlayRbxAssetNames(
    const std::filesystem::path& overlay_dir);

std::size_t DisableAssetNameMappings(std::uint8_t* data, std::size_t size,
                                     const std::vector<std::string>& names);

std::vector<std::string> WithoutShippedAssets(
    std::vector<std::string> names, const std::filesystem::path& asset_root);

}
}

#endif
