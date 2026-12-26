#ifndef MELON_RUNTIME_ROBLOX_CODE_PATCH_H_
#define MELON_RUNTIME_ROBLOX_CODE_PATCH_H_

#include <cstddef>
#include <cstdint>
#include <string_view>
#include <vector>

namespace melon {
namespace runtime {

struct CursorHookSegment {
  std::uintptr_t address = 0;
  const std::uint8_t* data = nullptr;
  std::size_t size = 0;
  bool executable = false;
};

std::vector<CursorHookSegment> LoadedImageSegments(std::uintptr_t image_base,
                                                   std::uintptr_t* image_end);

const CursorHookSegment* SegmentContaining(
    const std::vector<CursorHookSegment>& segments, std::uintptr_t address);

std::string_view GuestString(std::uintptr_t string);

std::uint8_t* AllocateNearImage(std::uintptr_t low, std::uintptr_t high,
                                std::size_t size);

bool WriteCode(std::uintptr_t address, const std::uint8_t* bytes,
               std::size_t size);

void EncodeRel32(std::uint8_t opcode, std::uintptr_t from,
                 std::uintptr_t target, std::uint8_t* out);

void EncodeAbsoluteJump(std::uintptr_t target, std::uint8_t* out);

bool FitsRel32(std::uintptr_t from, std::uintptr_t target);

}
}

#endif
