#ifndef MELON_LIBC_SHIM_VULKAN_ETC1_SKY_TRANSCODER_H_
#define MELON_LIBC_SHIM_VULKAN_ETC1_SKY_TRANSCODER_H_

#include <cstdint>
#include <vector>

namespace libc_shim {

void ConvertEtc1RgbBlockToBc1(const uint8_t *etc1, uint8_t *bc1);

bool LoadKeptSkyTextureForVulkan(const char *path,
                                  std::vector<unsigned char> *data);

bool TranscodeEtc1SkyTextureForVulkan(const char *path,
                                      std::vector<unsigned char> *data);

}

#endif
