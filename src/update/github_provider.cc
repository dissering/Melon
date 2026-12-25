// Copyright 2026 dissering
// SPDX-License-Identifier: GPL-3.0-or-later

// Release parsing (latest/per-tag documents, asset naming, ZIP magic)
// lives in the Rust github-provider crate (crates/github-provider);
// this file keeps the C++ provider class, HTTP fetch/download, URL
// trust checks, and orchestration behind the unchanged header API.
#include "update/github_provider.h"

#include <filesystem>
#include <string>
#include <utility>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_ghp_parse_latest(const char* json_text);
char* melon_ghp_parse_release(const char* json_text, uint64_t wanted_code);
int melon_ghp_zip_magic(const char* path);
void melon_ghp_free_string(char* text);
}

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

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_ghp_free_string(text);
  return result;
}

nlohmann::json ParseBlob(const std::string& contents) {
  return nlohmann::json::parse(contents, nullptr, false);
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

struct ReleaseInfo {
  std::string tag;
  std::string name;
  std::string asset_url;
  std::string error;
};

ReleaseInfo ParseRelease(std::string_view json_text, std::uint64_t wanted_code) {
  ReleaseInfo info;
  const std::string text(json_text);
  const std::string contents =
      TakeString(melon_ghp_parse_release(text.c_str(), wanted_code));
  const auto blob = ParseBlob(contents);
  if (blob.is_discarded() || !blob.is_object()) {
    info.error = "GitHub release metadata is not JSON";
    return info;
  }
  info.tag = blob.value("tag", std::string());
  info.name = blob.value("name", std::string());
  info.asset_url = blob.value("asset_url", std::string());
  info.error = blob.value("error", std::string());
  return info;
}

bool ZipMagic(const std::filesystem::path& path) {
  return melon_ghp_zip_magic(path.c_str()) != 0;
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
  const std::string bytes(metadata.bytes.begin(), metadata.bytes.end());
  const std::string contents = TakeString(melon_ghp_parse_latest(bytes.c_str()));
  const auto blob = ParseBlob(contents);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "GitHub release metadata is not JSON";
    return result;
  }
  result.error = blob.value("error", std::string());
  result.version_code = blob.value("version_code", std::uint64_t{0});
  result.version_name = blob.value("version_name", std::string());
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
  const std::string bytes(metadata.bytes.begin(), metadata.bytes.end());
  const ReleaseInfo release = ParseRelease(bytes, version.version_code);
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
