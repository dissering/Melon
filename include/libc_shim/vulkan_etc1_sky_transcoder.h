#ifndef MELON_LIBC_SHIM_VULKAN_ETC1_SKY_TRANSCODER_H_
#define MELON_LIBC_SHIM_VULKAN_ETC1_SKY_TRANSCODER_H_

#include <cstdint>
#include <vector>

namespace libc_shim {

// Converts one opaque ETC1 RGB block to an opaque BC1 RGB block.
void ConvertEtc1RgbBlockToBc1(const uint8_t *etc1, uint8_t *bc1);

// Returns a BC1 copy of the bundled sky texture kept from an earlier run, if
// one exists.
bool LoadKeptSkyTextureForVulkan(const char *path,
                                  std::vector<unsigned char> *data);

bool TranscodeEtc1SkyTextureForVulkan(const char *path,
                                      std::vector<unsigned char> *data);

} // namespace libc_shim

#endif // MELON_LIBC_SHIM_VULKAN_ETC1_SKY_TRANSCODER_H_
