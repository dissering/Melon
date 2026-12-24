#ifndef MELON_RUNTIME_SERVER_INFO_H_
#define MELON_RUNTIME_SERVER_INFO_H_

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>

#include <nlohmann/json_fwd.hpp>

namespace melon::runtime {

struct GameServerEndpoint {
  std::string address;
  std::uint16_t port = 0;
};

std::optional<GameServerEndpoint> ParseGameServerLog(std::string_view message);
// The DatacenterId on Roblox's "Transport selection" line, logged just
// before its join line.
std::optional<std::uint32_t> ParseDatacenterIdLog(std::string_view message);

std::string ParseIpInfoPlace(const nlohmann::json& document);

}  // namespace melon::runtime

#endif
