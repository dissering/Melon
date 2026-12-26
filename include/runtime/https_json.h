#ifndef MELON_RUNTIME_HTTPS_JSON_H_
#define MELON_RUNTIME_HTTPS_JSON_H_

#include <atomic>
#include <cstddef>
#include <optional>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace melon::runtime {

void EnsureCurlInitialized();
std::optional<std::string> GetHttpsBytes(const std::string& url,
                                        std::size_t limit,
                                        const std::atomic<bool>* cancel = nullptr);
std::optional<nlohmann::json> GetHttpsJson(
    const std::string& url, const std::atomic<bool>* cancel = nullptr);

struct HttpsReply {
  long status = 0;
  std::string body;
  std::string csrf_token;
};
std::optional<HttpsReply> PostHttpsJson(
    const std::string& url, const std::string& body, const std::string& cookie,
    const std::string& csrf_token, const std::vector<std::string>& headers = {},
    const std::atomic<bool>* cancel = nullptr);

}

#endif
