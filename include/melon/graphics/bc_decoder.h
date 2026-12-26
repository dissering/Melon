#ifndef MELON_GRAPHICS_BC_DECODER_H_
#define MELON_GRAPHICS_BC_DECODER_H_

#include <cstddef>
#include <cstdint>

#include "melon/graphics/etc2_decoder.h"

namespace melon::graphics {

enum class BcFormat {
  kBc4,
  kBc4Signed,
  kBc5,
  kBc5Signed,
  kBc7,
};

BcFormat BcFormatFor(EtcFormat format);

std::size_t BcBlockBytes(BcFormat format);

bool DecodeBcBlock(BcFormat format, const std::uint8_t* block,
                   std::uint8_t* texels);

}

#endif
