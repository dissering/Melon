#ifndef MELON_VR_MIRROR_SHM_H_
#define MELON_VR_MIRROR_SHM_H_

#include <cstdint>

namespace melon::vr {

struct VrMirrorHeader {
  std::uint32_t magic;
  std::uint32_t header_bytes;
  std::uint64_t seq;
  std::uint64_t frame;
  std::uint32_t width;
  std::uint32_t height;
  std::uint32_t format;
  std::uint32_t flags;
  std::uint64_t producer_ns;
  std::uint64_t published_pairs;
  std::uint64_t reserved;
};

inline constexpr std::uint32_t kVrMirrorMagic = 0x3152564D;
inline constexpr std::uint32_t kVrMirrorHeaderBytes = 64;
inline constexpr std::uint32_t kVrMirrorFlagValid = 1u << 0;

inline std::uint64_t VrMirrorBytes(std::uint32_t width, std::uint32_t height) {
  return static_cast<std::uint64_t>(kVrMirrorHeaderBytes) +
         2ull * static_cast<std::uint64_t>(width) *
             static_cast<std::uint64_t>(height) * 4ull;
}

}

#endif
