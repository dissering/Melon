#ifndef MELON_SERVICES_CURSOR_PICTURE_SOURCE_H_
#define MELON_SERVICES_CURSOR_PICTURE_SOURCE_H_

#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "services/http_client.h"

namespace melon {
namespace services {

std::string LocalCursorAssetPath(std::string_view content);

std::optional<std::uint64_t> CursorAssetId(std::string_view content);

std::vector<std::filesystem::path> LocalCursorPictureCandidates(
    std::string_view relative_path, const std::filesystem::path& overlay_dir,
    const std::filesystem::path& asset_root);

class CursorPictureSource {
 public:
  CursorPictureSource(HttpClient* http,
                      std::function<std::string()> read_cookie,
                      std::filesystem::path overlay_dir,
                      std::function<std::filesystem::path()> asset_root);

  std::string Fetch(const std::string& content);

 private:
  std::string Download(std::uint64_t asset_id);

  HttpClient* http_ = nullptr;
  std::function<std::string()> read_cookie_;
  std::filesystem::path overlay_dir_;
  std::function<std::filesystem::path()> asset_root_;
};

}
}

#endif
