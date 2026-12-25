// SPDX-License-Identifier: Apache-2.0

// APKPure metadata scraping (version markers, embedded download URLs,
// ZIP magic) lives in the Rust apkpure-provider crate
// (crates/apkpure-provider); this file keeps the HTTP fetch, the
// libcurl-based trusted-URL check (passed to Rust as a callback), and
// the download orchestration behind the unchanged header API.
#include "update/apkpure_provider.h"

#include <cctype>
#include <cstring>
#include <string>
#include <utility>

#include <nlohmann/json.hpp>

#include "compat/guest_abi.h"

extern "C" {
char* melon_apk_parse_latest(const unsigned char* metadata, size_t len,
                             size_t trust_addr, void* trust_ctx);
char* melon_apk_parse_exact(const unsigned char* metadata, size_t len,
                            const char* version, uint64_t version_code,
                            size_t trust_addr, void* trust_ctx);
int melon_apk_zip_magic(const char* path);
void melon_apk_free_string(char* text);
}

namespace melon::update {
namespace {

constexpr std::size_t kMaximumMetadataBytes = 4U * 1024U * 1024U;
constexpr std::size_t kMaximumArchiveBytes = 1024ULL * 1024ULL * 1024ULL;
constexpr std::string_view kApiUrl =
    "https://api.pureapk.com/m/v3/cms/app_version?hl=en-US&package_name="
    "com.roblox.client";

const std::vector<std::string> kMetadataHosts = {"api.pureapk.com"};
const std::vector<std::string> kDownloadHosts = {"pureapk.com", "apkpure.com",
                                                 "winudf.com"};

extern "C" int ApkPureTrustTrampoline(const char* url, void* ctx) {
  const auto& hosts = *static_cast<const std::vector<std::string>*>(ctx);
  return IsTrustedHttpsUrl(url != nullptr ? url : "", hosts) ? 1 : 0;
}

size_t TrustAddress() {
  size_t address = 0;
  auto function = &ApkPureTrustTrampoline;
  std::memcpy(&address, &function, sizeof(address));
  return address;
}

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_apk_free_string(text);
  return result;
}

bool ZipMagic(const std::filesystem::path& path) {
  return melon_apk_zip_magic(path.c_str()) != 0;
}

bool VersionCharacter(unsigned char character) {
  return std::isalnum(character) || character == '.' || character == '+' ||
         character == '_' || character == '-';
}

HttpBytesResult FetchMetadata(std::string_view architecture) {
  HttpTransferRequest request;
  request.url = std::string(kApiUrl);
  request.headers = {
      "x-cv: 3172501",
      "x-sv: 29",
      "x-gp: 1",
      "x-abis: " + std::string(architecture),
  };
  request.allowed_hosts = kMetadataHosts;
  request.maximum_bytes = kMaximumMetadataBytes;
  request.connect_timeout_ms = 5000;
  request.transfer_timeout_ms = 15000;
  request.maximum_attempts = 2;
  return DownloadBytes(request);
}

}  // namespace

ProviderVersion ParseApkPureLatestMetadata(std::string_view metadata) {
  ProviderVersion result;
  const std::string contents = TakeString(melon_apk_parse_latest(
      reinterpret_cast<const unsigned char*>(metadata.data()), metadata.size(),
      TrustAddress(), const_cast<std::vector<std::string>*>(&kDownloadHosts)));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "APKPure metadata contains no downloadable version identity";
    return result;
  }
  result.version_name = blob.value("version_name", std::string());
  result.version_code = blob.value("version_code", std::uint64_t{0});
  result.error = blob.value("error", std::string());
  return result;
}

std::vector<std::string> ParseApkPureExactDownloadUrls(
    std::string_view metadata, std::string_view version, std::string* error,
    std::uint64_t version_code) {
  if (error != nullptr) error->clear();
  const std::string wanted(version);
  const std::string contents = TakeString(melon_apk_parse_exact(
      reinterpret_cast<const unsigned char*>(metadata.data()), metadata.size(),
      wanted.c_str(), version_code, TrustAddress(),
      const_cast<std::vector<std::string>*>(&kDownloadHosts)));
  std::vector<std::string> result;
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    if (error != nullptr) {
      *error = "APKPure does not offer the requested exact version";
    }
    return result;
  }
  if (error != nullptr) *error = blob.value("error", std::string());
  if (blob.contains("urls") && blob["urls"].is_array()) {
    for (const auto& url : blob["urls"]) {
      if (url.is_string()) result.push_back(url.get<std::string>());
    }
  }
  return result;
}

ApkPureProvider::ApkPureProvider(MetadataFetcher metadata, Downloader download)
    : metadata_(std::move(metadata)), download_(std::move(download)) {
  if (!metadata_) metadata_ = FetchMetadata;
}

ProviderVersion ApkPureProvider::CheckLatest() const {
  const HttpBytesResult metadata =
      metadata_(compat::kGuestAbi);
  if (!metadata) return ProviderVersion{{}, 0, metadata.error};
  return ParseApkPureLatestMetadata(metadata.bytes);
}

ProviderDownloadResult ApkPureProvider::DownloadExact(
    const ProviderVersion& version,
    const std::filesystem::path& output_directory, int progress_fd) const {
  return DownloadVerified(version, output_directory, progress_fd, {});
}

ProviderDownloadResult ApkPureProvider::DownloadVerified(
    const ProviderVersion& version,
    const std::filesystem::path& output_directory, int progress_fd,
    const ArchiveValidator& validate) const {
  ProviderDownloadResult result;
  result.source = std::string(name());
  if (!version || version.version_name.size() > 128 ||
      !std::all_of(version.version_name.begin(), version.version_name.end(),
                   [](unsigned char character) {
                     return VersionCharacter(character);
                   })) {
    result.error = "invalid APKPure version";
    return result;
  }
  std::error_code filesystem_error;
  std::filesystem::create_directories(output_directory, filesystem_error);
  if (filesystem_error ||
      std::filesystem::is_symlink(output_directory, filesystem_error)) {
    result.error = "cannot create APKPure download directory";
    return result;
  }
  HttpBytesResult metadata = metadata_(compat::kGuestAbi);
  if (!metadata) {
    result.error = metadata.error;
    return result;
  }
  std::string parse_error;
  std::vector<std::string> urls = ParseApkPureExactDownloadUrls(
      metadata.bytes, version.version_name, &parse_error, version.version_code);
  if (urls.empty()) {
    metadata = metadata_("arm64-v8a,armeabi-v7a,armeabi,x86,x86_64");
    if (!metadata) {
      result.error = metadata.error;
      return result;
    }
    urls = ParseApkPureExactDownloadUrls(metadata.bytes, version.version_name,
                                         &parse_error, version.version_code);
  }
  if (!parse_error.empty()) {
    result.error = parse_error;
    return result;
  }
  // A rejected archive explains the failure better than a later transfer error.
  std::string rejection;
  for (std::size_t index = 0; index < urls.size(); ++index) {
    const bool xapk = urls[index].find(".xapk") != std::string::npos;
    const std::filesystem::path destination =
        output_directory /
        ("candidate-" + std::to_string(index + 1) + (xapk ? ".xapk" : ".apk"));
    HttpTransferRequest request;
    request.url = urls[index];
    request.allowed_hosts = kDownloadHosts;
    request.maximum_bytes = kMaximumArchiveBytes;
    // Several hundred MiB over a slow link is not a failed transfer; the
    // quarter-hour cap failed those users outright. Stalls are caught by the
    // low-speed guard instead.
    request.transfer_timeout_ms = 0;
    const auto accept = [&]() {
      result.archives = {destination};
      result.error.clear();
      if (validate) result.error = validate(result);
      if (result) return true;
      rejection = result.error;
      result.archives.clear();
      std::filesystem::remove(destination, filesystem_error);
      return false;
    };
    if (ZipMagic(destination) && accept()) return result;
    const auto downloaded = download_(request, destination, progress_fd);
    if (!downloaded || !ZipMagic(destination)) {
      std::filesystem::remove(destination, filesystem_error);
      result.error = downloaded ? "APKPure response is not a ZIP archive"
                                : downloaded.error;
      continue;
    }
    if (accept()) return result;
  }
  if (!rejection.empty()) result.error = rejection;
  if (result.error.empty()) result.error = "APKPure returned no usable APK";
  return result;
}

}  // namespace melon::update
