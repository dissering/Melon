#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace melon {
namespace runtime {

class RobloxCookieJar {
 public:
  struct Cookie {
    std::string name;
    std::string value;
    std::string domain;
    std::string path;
    bool host_only = false;
    bool secure = false;
    std::int64_t expires = 0;
  };

  RobloxCookieJar() = default;
  RobloxCookieJar(const RobloxCookieJar&) = delete;
  RobloxCookieJar& operator=(const RobloxCookieJar&) = delete;
  RobloxCookieJar(RobloxCookieJar&&) noexcept = default;
  RobloxCookieJar& operator=(RobloxCookieJar&& other) noexcept;
  ~RobloxCookieJar();

  static RobloxCookieJar Parse(std::string_view json);
  std::string Serialize() const;

  bool Apply(std::string_view url, const std::vector<std::string>& set_cookies,
             std::int64_t now);

  std::string StartupHeader(std::int64_t now) const;

  const std::vector<Cookie>& cookies() const { return cookies_; }

 private:
  std::vector<Cookie> cookies_;
};

std::string CombineRobloxStartupCookies(std::string_view credential,
                                        std::string_view jar_header,
                                        std::string_view browser_tracker = {});

}
}
