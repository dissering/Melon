#ifndef MELON_UPDATE_MELON_RELEASE_H_
#define MELON_UPDATE_MELON_RELEASE_H_

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "update/melon_install_method.h"

namespace melon::update {

inline constexpr char kReleaseDownloadPrefix[] =
    "https://github.com/dissering/Melon/releases/download/";
inline constexpr char kSumsAsset[] = "SHA256SUMS";
inline constexpr char kSumsSignatureAsset[] = "SHA256SUMS.sig";

struct ReleaseAsset {
  std::string name;
  std::string url;
  std::uint64_t size = 0;
};

struct MelonRelease {
  std::string version;
  std::string page;
  std::vector<ReleaseAsset> assets;

  const ReleaseAsset* Find(std::string_view name) const;
};

std::optional<MelonRelease> ParseLatestRelease(std::string_view body,
                                                  std::string* error = nullptr);

std::optional<int> CompareVersions(std::string_view a, std::string_view b);

std::optional<std::string> AssetNameFor(const InstallMethod& method,
                                        std::string_view version);

std::optional<std::map<std::string, std::string>> ParseSums(
    std::string_view text, std::string* error = nullptr);

bool VerifyEd25519(std::string_view message, std::string_view signature,
                   std::string_view public_key_pem,
                   std::string* error = nullptr);

}

#endif
