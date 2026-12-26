#ifndef MELON_RUNTIME_PLACE_METADATA_H_
#define MELON_RUNTIME_PLACE_METADATA_H_

#include <atomic>
#include <cstdint>
#include <string>
#include <string_view>

namespace melon::places {

struct PlaceMetadata {
  std::string name;
  std::string creator_name;
  std::string icon_url;
};

std::string TruncateUtf8(std::string value, std::size_t maximum);
bool IsSafeExternalImageUrl(std::string_view url);

PlaceMetadata ResolvePlaceMetadata(std::int64_t place_id,
                                   const std::atomic<bool>* cancel,
                                   std::string_view icon_size = "512x512");

}

#endif
