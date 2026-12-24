#ifndef MELON_RUNTIME_ROBLOX_FULLSCREEN_RUNTIME_BRIDGE_INTERNAL_H_
#define MELON_RUNTIME_ROBLOX_FULLSCREEN_RUNTIME_BRIDGE_INTERNAL_H_

#include <cstddef>
#include <cstdint>

namespace melon {
namespace runtime {
namespace internal {

// Verifies the stable semantic instructions of the current setter without
// depending on relocation-specific call displacements.
bool HasExpectedFullscreenSetterContract(const std::uint8_t* code,
                                         std::size_t size);

}  // namespace internal
}  // namespace runtime
}  // namespace melon

#endif  // MELON_RUNTIME_ROBLOX_FULLSCREEN_RUNTIME_BRIDGE_INTERNAL_H_
