#ifndef MELON_RUNTIME_SERVER_LOCATIONS_H_
#define MELON_RUNTIME_SERVER_LOCATIONS_H_

#include <atomic>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <mutex>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace melon::servers {

inline constexpr std::string_view kMelonServerListUrl =
    "https://gist.githubusercontent.com/dissering/74581a0fcf4ef7c20823161e1d7a43ef/raw/"
    "server-locations.json";
inline constexpr std::string_view kCommunityServerListUrl =
    "https://raw.githubusercontent.com/Maneetbal/roblox-server-locations/main/database.json";
inline constexpr std::size_t kMaximumListBytes = 4U << 20;
inline constexpr std::size_t kMaximumRanges = 50000;
inline constexpr std::int64_t kListRetrySeconds = 3600;

struct ServerListSource {
  std::string_view url;
  std::string_view name;
  std::string_view tag;
  std::string_view cache_file;
  std::int64_t refresh_seconds = 0;
};

inline constexpr ServerListSource kMelonServerList{
    kMelonServerListUrl, "melon server list", "melon", "melon-server-locations.json",
    24 * 3600};
inline constexpr ServerListSource kCommunityServerList{
    kCommunityServerListUrl, "community server list", "community", "server-locations.json",
    7 * 24 * 3600};

struct ServerRange {
  std::uint32_t network = 0;
  int prefix = 0;
  std::string place;
  bool stun = false;
};

std::vector<ServerRange> ParseServerLocationList(std::string_view text);
std::string FindServerPlace(const std::vector<ServerRange>& ranges,
                            std::string_view address);
std::optional<std::uint32_t> FindStunBlock(const std::vector<ServerRange>& ranges,
                                           std::string_view address);
std::string CountryCode(std::string_view country);

class ServerLocationList {
 public:
  using Fetch = std::function<std::optional<std::string>(
      const std::string& url, const std::atomic<bool>* cancel)>;
  using Clock = std::function<std::int64_t()>;

  ServerLocationList(ServerListSource source, std::filesystem::path cache_file, Fetch fetch,
                     Clock clock);

  std::string Find(std::string_view address, const std::atomic<bool>* cancel);
  std::optional<std::uint32_t> StunBlockFor(std::string_view address);
  const ServerListSource& source() const { return source_; }

 private:
  void Load();
  void Refresh(std::int64_t now, const std::atomic<bool>* cancel);

  ServerListSource source_;
  std::filesystem::path cache_file_;
  Fetch fetch_;
  Clock clock_;
  std::mutex mutex_;
  bool loaded_ = false;
  std::int64_t fetched_at_ = 0;
  std::int64_t tried_at_ = 0;
  std::vector<ServerRange> ranges_;
};

}

#endif
