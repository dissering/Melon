#ifndef MELON_RUNTIME_ROBLOX_FULLSCREEN_RUNTIME_BRIDGE_INTERNAL_H_
#define MELON_RUNTIME_ROBLOX_FULLSCREEN_RUNTIME_BRIDGE_INTERNAL_H_

#include <cstddef>
#include <cstdint>

namespace melon {
namespace runtime {
namespace internal {

bool HasExpectedFullscreenSetterContract(const std::uint8_t* code,
                                         std::size_t size);

}
}
}

#endif
