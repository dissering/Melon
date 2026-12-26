#ifndef MELON_GRAPHICS_GLES_TEXT_OVERLAY_COMPOSITOR_H_
#define MELON_GRAPHICS_GLES_TEXT_OVERLAY_COMPOSITOR_H_

#include <memory>

#include "melon/graphics/text_overlay_frame.h"

struct SDL_Window;

namespace melon::graphics {

struct GlesTextOverlaySource {
  bool (*may_present)() = nullptr;
  bool (*query)(MelonTextOverlayFrameInfo *) = nullptr;
  bool (*copy)(std::uint64_t, void *, std::size_t) = nullptr;
  std::uint32_t (*query_layers)(MelonTextOverlayFrameInfo *,
                                std::uint32_t) = nullptr;
};

class GlesTextOverlayCompositor {
public:
  explicit GlesTextOverlayCompositor(GlesTextOverlaySource source);
  ~GlesTextOverlayCompositor();

  bool Draw(SDL_Window *window);

private:
  struct Impl;
  std::unique_ptr<Impl> impl_;
};

}

#endif
