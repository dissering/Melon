#ifndef MELON_RUNTIME_PLACE_CACHE_H_
#define MELON_RUNTIME_PLACE_CACHE_H_

#include <cstdint>
#include <filesystem>
#include <optional>
#include <string>
#include <string_view>

namespace melon::places {

inline constexpr std::int64_t kPlaceInfoAge = 7 * 24 * 60 * 60;
inline constexpr std::int64_t kFailedLookupAge = 60 * 60;

struct CachedPlace {
  std::string name;
  std::filesystem::path icon;
  std::int64_t fetched_at = 0;
};

std::filesystem::path PlaceCacheDir(const std::filesystem::path& cache_root);
std::optional<CachedPlace> ReadCachedPlace(const std::filesystem::path& dir,
                                           std::int64_t place_id);
bool NeedsRefresh(const std::optional<CachedPlace>& place, std::int64_t now);
bool StoreCachedPlace(const std::filesystem::path& dir, std::int64_t place_id,
                      std::string_view name, std::string_view icon,
                      std::int64_t now, std::string* error);

}

#endif
