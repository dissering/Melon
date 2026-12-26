#ifndef MELON_RUNTIME_ROBLOX_CURSOR_HOOK_H_
#define MELON_RUNTIME_ROBLOX_CURSOR_HOOK_H_

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "melon/cursor_image.h"
#include "runtime/roblox_code_patch.h"

namespace melon {
namespace runtime {

enum class RobloxCursorKind : std::uint8_t {
  kOther,
  kArrow,
  kPointer,
  kText,
  kCustom,
};

RobloxCursorKind ClassifyRobloxCursorContent(std::string_view content);

bool IsHardwareCursorContent(std::string_view content);

std::shared_ptr<CursorImage> DecodeCustomCursor(const std::uint8_t* data,
                                                std::size_t size,
                                                int max_dimension);

bool IsStockSystemCursorAsset(std::string_view path);

std::vector<std::string> StockSystemCursorAssetNames();

const std::uint8_t* TransparentCursorPng(std::size_t* size);

struct CursorRenderSite {
  std::uintptr_t render_function = 0;
  std::uintptr_t content_type_call = 0;
  std::uintptr_t content_type_function = 0;
  std::uintptr_t max_dimension_flag = 0;
};

std::optional<CursorRenderSite> LocateCursorRenderSite(
    const std::vector<CursorHookSegment>& segments, std::string* error);

using RobloxCursorPictureFetcher = std::string (*)(void* context,
                                                   const std::string& content);

struct RobloxCursorOptions {
  bool system_theme = false;
  bool hardware = false;
  RobloxCursorPictureFetcher fetch = nullptr;
  void* fetch_context = nullptr;
  bool (*desktop_shows_cursor)() = nullptr;
};

using RobloxCursorObserver =
    void (*)(RobloxCursorKind kind,
             const std::shared_ptr<const CursorImage>& image);

bool InstallRobloxCursorHooks(std::uintptr_t image_base,
                              RobloxCursorOptions options,
                              RobloxCursorObserver observer,
                              std::string* error);

bool RobloxCursorHooksInstalled();

bool RobloxCursorThemeActive();

}
}

#endif
