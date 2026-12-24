#ifndef MELON_GRAPHICS_TEXT_OVERLAY_FRAME_H_
#define MELON_GRAPHICS_TEXT_OVERLAY_FRAME_H_

#include <cstddef>
#include <cstdint>

// Process-local ABI for host compositors. Pixels are RGBA8; consumers must copy a
// matching revision before the producer clears its storage.
struct MelonTextOverlayFrameInfo {
  static constexpr std::uint32_t kAbiVersion = 2;

  std::uint32_t abi_version = kAbiVersion;
  std::uint32_t visible = 0;
  std::uint64_t revision = 0;
  // Coordinates are logical, not swapchain pixels.
  std::uint32_t coordinate_width = 0;
  std::uint32_t coordinate_height = 0;
  std::int32_t x = 0;
  std::int32_t y = 0;
  std::uint32_t width = 0;
  std::uint32_t height = 0;
  std::uint32_t row_bytes = 0;
  std::uint64_t rgba_bytes = 0;
};

inline constexpr std::uint32_t kMelonTextOverlayMaxLayers = 8;

extern "C" {

// false guarantees no overlay; true still requires a synchronized query.
bool melon_text_overlay_may_present();
bool melon_text_overlay_query(MelonTextOverlayFrameInfo* frame);
bool melon_text_overlay_copy(std::uint64_t revision, void* rgba,
                                std::size_t rgba_capacity);
// Every visible layer, bottom first; returns how many were written. Each
// layer's revision is unique across layers and goes to copy as it is.
std::uint32_t melon_text_overlay_query_layers(
    MelonTextOverlayFrameInfo* frames, std::uint32_t capacity);

}  // extern "C"

#endif  // MELON_GRAPHICS_TEXT_OVERLAY_FRAME_H_
