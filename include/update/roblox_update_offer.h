#ifndef MELON_UPDATE_ROBLOX_UPDATE_OFFER_H_
#define MELON_UPDATE_ROBLOX_UPDATE_OFFER_H_

#include <cstdint>
#include <filesystem>
#include <string>
#include <string_view>

namespace melon::update {

struct RobloxUpdateOffer {
  std::string installed_name;
  std::uint64_t installed_code = 0;
  std::string newer_name;
  std::uint64_t newer_code = 0;
  std::uint64_t download_bytes = 0;
};

std::filesystem::path RobloxCatalogPath(const std::filesystem::path& executable,
                                        const std::filesystem::path& fallback);

RobloxUpdateOffer ReadRobloxUpdateOffer(const std::filesystem::path& data_root,
                                        const std::filesystem::path& catalog,
                                        std::string_view runtime_build_id,
                                        std::string_view checked_name = {},
                                        std::uint64_t checked_code = 0);

}

#endif
