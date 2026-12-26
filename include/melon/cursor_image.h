#ifndef MELON_CURSOR_IMAGE_H_
#define MELON_CURSOR_IMAGE_H_

#include <cstdint>
#include <vector>

namespace melon {

struct CursorImage {
  std::uint32_t width = 0;
  std::uint32_t height = 0;
  std::uint32_t hot_x = 0;
  std::uint32_t hot_y = 0;
  std::vector<std::uint8_t> rgba;
};

}

#endif
