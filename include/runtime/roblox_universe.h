#ifndef MELON_RUNTIME_ROBLOX_UNIVERSE_H_
#define MELON_RUNTIME_ROBLOX_UNIVERSE_H_

#include <atomic>
#include <cstdint>
#include <optional>

#include <nlohmann/json.hpp>

namespace melon::runtime {

std::optional<std::int64_t> ParseUniverseId(const nlohmann::json& answer);

std::optional<std::int64_t> LookUpUniverseId(std::int64_t place_id,
                                             const std::atomic<bool>* cancel);

}

#endif
