#ifndef MELON_UPDATE_GITHUB_PROVIDER_H_
#define MELON_UPDATE_GITHUB_PROVIDER_H_

#include <filesystem>
#include <functional>
#include <string>
#include <string_view>

#include "update/apk_provider.h"
#include "update/http_download.h"

namespace melon::update {

// Downloads Roblox APKs from the Roblox-DeployHistory-Updates/android-runner
// GitHub releases (tag = version code, assets=com.roblox.client-<code>.apk
// universal APK and manifest.json).
class GitHubProvider final : public ApkProvider {
 public:
  using MetadataFetcher = std::function<HttpBytesResult(std::string_view)>;
  using Downloader = std::function<HttpDownloadResult(
      const HttpTransferRequest&, const std::filesystem::path&, int)>;

  explicit GitHubProvider(MetadataFetcher metadata = {},
                          Downloader download = DownloadFile);
  std::string_view name() const override { return "github"; }

  ProviderVersion CheckLatest() const override;

  ProviderDownloadResult DownloadExact(
      const ProviderVersion& version,
      const std::filesystem::path& output_directory,
      int progress_fd = -1) const override;
  ProviderDownloadResult DownloadVerified(
      const ProviderVersion& version,
      const std::filesystem::path& output_directory, int progress_fd,
      const ArchiveValidator& validate) const override;

 private:
  MetadataFetcher metadata_;
  Downloader download_;
};

}  // namespace melon::update

#endif  // MELON_UPDATE_GITHUB_PROVIDER_H_
