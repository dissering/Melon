// Copyright 2026 dissering
// SPDX-License-Identifier: GPL-3.0-or-later

#include "update/github_provider.h"

#include <sys/statvfs.h>

#include <algorithm>
#include <cctype>
#include <charconv>
#include <filesystem>
#include <fstream>
#include <string>
#include <utility>

#include <nlohmann/json.hpp>

#include "update/http_download.h"

namespace melon::update {
namespace {

constexpr std::size_t kMaximumMetadataBytes = 4U * 1024U * 1024U;
constexpr std::size_t kMaximumArchiveBytes = 1024ULL * 1024ULL * 1024ULL;
constexpr std::string_view kApiBase =
    "https://api.github.com/repos/Roblox-DeployHistory-Updates/android-runner";

const std::vector<std::string> kMetadataHosts = {"api.github.com"};
const std::vector<std::string> kDownloadHosts = {
    "github.com", "api.github.com", "objects.githubusercontent.com",
    "release-assets.githubusercontent.com"};

bool ZipMagic(const std::filesystem::path& path) {
  std::ifstream input(path, std::ios::binary);
  char magic[4] = {};
  input.read(magic, sizeof(magic));
  return input.gcount() == 4 && magic[0] == 'P' && magic[1] == 'K' &&
         (magic[2] == 3 || magic[2] == 5 || magic[2] == 7) &&
         (magic[3] == 4 || magic[3] == 6 || magic[3] == 8);
}

HttpBytesResult FetchJson(std::string_view url) {
  HttpTransferRequest request;
  request.url = std::string(url);
  request.headers = {"Accept: application/vnd.github+json",
                     "X-GitHub-Api-Version: 2022-11-28"};
  request.allowed_hosts = kMetadataHosts;
  request.maximum_bytes = kMaximumMetadataBytes;
  request.connect_timeout_ms = 5000;
  request.transfer_timeout_ms = 15000;
  request.maximum_attempts = 2;
  return DownloadBytes(request);
}

std::string AssetNameForCode(std::uint64_t version_code) {
  return "com.roblox.client-" + std::to_string(version_code) + ".apk";
}

struct ReleaseInfo {
  std::string tag;
  std::string name;
  std::string asset_url;
  std::string error;
};

ReleaseInfo ParseRelease(std::string_view json_text, std::uint64_t wanted_code) {
  ReleaseInfo info;
  const nlohmann::json doc = nlohmann::json::parse(json_text, nullptr, false);
  if (doc.is_discarded() || !doc.is_object()) {
    info.error = "GitHub release metadata is not JSON";
    return info;
  }
  info.tag = doc.value("tag_name", std::string());
  info.name = doc.value("name", std::string());
  const std::string wanted = AssetNameForCode(wanted_code);
  if (auto assets = doc.find("assets"); assets != doc.end() && assets->is_array()) {
    for (const auto& asset : *assets) {
      if (asset.value("name", std::string()) == wanted) {
        info.asset_url = asset.value("browser_download_url", std::string());
        break;
      }
    }
  }
  if (info.asset_url.empty()) {
    info.error = "GitHub release has no " + wanted + " asset";
  }
  return info;
}

}  // namespace

GitHubProvider::GitHubProvider(MetadataFetcher metadata, Downloader download)
    : metadata_(metadata ? std::move(metadata) : MetadataFetcher(FetchJson)),
      download_(download ? std::move(download) : Downloader(DownloadFile)) {}

ProviderVersion GitHubProvider::CheckLatest() const {
  ProviderVersion result;
  const HttpBytesResult metadata = metadata_(std::string(kApiBase) + "/releases/latest");
  if (!metadata) {
    result.error = metadata.error;
    return result;
  }
  const nlohmann::json doc =
      nlohmann::json::parse(metadata.bytes, nullptr, false);
  if (doc.is_discarded() || !doc.is_object()) {
    result.error = "GitHub release metadata is not JSON";
    return result;
  }
  const std::string tag = doc.value("tag_name", std::string());
  std::uint64_t code = 0;
  const auto [end, ec] = std::from_chars(tag.data(), tag.data() + tag.size(), code);
  if (ec != std::errc() || end != tag.data() + tag.size() || code == 0) {
    result.error = "GitHub latest release tag is not a version code: " + tag;
    return result;
  }
  std::string name = doc.value("name", std::string());
  if (const std::size_t paren = name.find(" ("); paren != std::string::npos) {
    name = name.substr(0, paren);
  }
  result.version_code = code;
  result.version_name = name.empty() ? tag : name;
  return result;
}

ProviderDownloadResult GitHubProvider::DownloadExact(
    const ProviderVersion& version, const std::filesystem::path& output_directory,
    int progress_fd) const {
  return DownloadVerified(version, output_directory, progress_fd, {});
}

ProviderDownloadResult GitHubProvider::DownloadVerified(
    const ProviderVersion& version, const std::filesystem::path& output_directory,
    int progress_fd, const ArchiveValidator& validate) const {
  ProviderDownloadResult result;
  result.source = std::string(name());
  if (!version || version.version_code == 0) {
    result.error = "invalid GitHub version";
    return result;
  }
  std::error_code filesystem_error;
  std::filesystem::create_directories(output_directory, filesystem_error);
  if (filesystem_error ||
      std::filesystem::is_symlink(output_directory, filesystem_error)) {
    result.error = "cannot create GitHub download directory";
    return result;
  }
  const HttpBytesResult metadata =
      metadata_(std::string(kApiBase) + "/releases/tags/" +
                std::to_string(version.version_code));
  if (!metadata) {
    result.error = metadata.error;
    return result;
  }
  const ReleaseInfo release = ParseRelease(metadata.bytes, version.version_code);
  if (!release.error.empty()) {
    result.error = release.error;
    return result;
  }
  if (!IsTrustedHttpsUrl(release.asset_url, kDownloadHosts)) {
    result.error = "GitHub asset URL is not trusted";
    return result;
  }
  const std::filesystem::path destination = output_directory / "candidate-1.apk";
  HttpTransferRequest request;
  request.url = release.asset_url;
  request.allowed_hosts = kDownloadHosts;
  request.maximum_bytes = kMaximumArchiveBytes;
  request.transfer_timeout_ms = 0;
  const auto downloaded = download_(request, destination, progress_fd);
  if (!downloaded || !ZipMagic(destination)) {
    std::filesystem::remove(destination, filesystem_error);
    result.error = downloaded ? "GitHub response is not a ZIP archive"
                              : downloaded.error;
    return result;
  }
  result.archives = {destination};
  if (validate) result.error = validate(result);
  if (!result) {
    std::filesystem::remove(destination, filesystem_error);
    result.archives.clear();
  }
  return result;
}

}  // namespace melon::update
