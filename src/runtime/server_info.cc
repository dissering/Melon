#include "runtime/server_info.h"

#include <arpa/inet.h>
#include <sys/stat.h>

#include <algorithm>
#include <charconv>
#include <cmath>
#include <utility>

#include <nlohmann/json.hpp>

#include "runtime/environment.h"
#include "runtime/runtime_config_file.h"

namespace melon::runtime {

std::optional<GameServerEndpoint> ParseGameServerLog(std::string_view message) {
  constexpr std::string_view kAddress = "UDMUX Address = ";
  constexpr std::string_view kPort = "Port = ";
  const std::size_t address_begin = message.find(kAddress);
  if (address_begin == std::string_view::npos) {
    return std::nullopt;
  }
  const std::string_view rest = message.substr(address_begin + kAddress.size());
  const std::size_t comma = rest.find(',');
  if (comma == std::string_view::npos || comma > INET_ADDRSTRLEN) {
    return std::nullopt;
  }
  GameServerEndpoint endpoint;
  endpoint.address = std::string(rest.substr(0, comma));
  in_addr parsed{};
  if (inet_pton(AF_INET, endpoint.address.c_str(), &parsed) != 1) {
    return std::nullopt;
  }
  const std::size_t port_begin = rest.find(kPort, comma);
  if (port_begin == std::string_view::npos) {
    return std::nullopt;
  }
  const std::string_view digits = rest.substr(port_begin + kPort.size());
  unsigned int port = 0;
  const auto [end, error] =
      std::from_chars(digits.data(), digits.data() + digits.size(), port);
  if (error != std::errc() || end == digits.data() || port == 0 ||
      port > 65535) {
    return std::nullopt;
  }
  endpoint.port = static_cast<std::uint16_t>(port);
  return endpoint;
}

std::optional<std::uint32_t> ParseDatacenterIdLog(std::string_view message) {
  constexpr std::string_view kKey = "DatacenterId=";
  const std::size_t begin = message.find(kKey);
  if (begin == std::string_view::npos) return std::nullopt;
  const std::string_view digits = message.substr(begin + kKey.size());
  std::uint32_t id = 0;
  const auto [end, error] = std::from_chars(digits.data(), digits.data() + digits.size(), id);
  if (error != std::errc() || end == digits.data() || id == 0) return std::nullopt;
  return id;
}

std::string ParseIpInfoPlace(const nlohmann::json& document) {
  if (!document.is_object()) {
    return {};
  }
  const auto text = [&document](const char* key) {
    const auto found = document.find(key);
    return found != document.end() && found->is_string()
               ? found->get<std::string>()
               : std::string();
  };
  const auto bogon = document.find("bogon");
  if (bogon != document.end() && bogon->is_boolean() && bogon->get<bool>()) {
    return {};
  }
  std::string place = text("city");
  // Roblox's head office, given for blocks ipinfo cannot place.
  if (place == "San Mateo" && text("org").rfind("AS22697 ", 0) == 0) {
    return {};
  }
  if (place.empty()) {
    place = text("region");
  }
  const std::string country = text("country");
  if (place.empty()) {
    return country;
  }
  return country.empty() ? place : place + ", " + country;
}

}  // namespace melon::runtime
