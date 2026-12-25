// SPDX-License-Identifier: Apache-2.0

// Pinned-source matching and archive validation live in the Rust
// pinned-provider crate (crates/pinned-provider); this file keeps the
// catalog read, the libcurl-based trusted-URL check, and the download
// orchestration behind the unchanged header API. (The Rust side defers
// only the trust check: every archive-level failure shares one error
// string, so the split is not observable.)
#include "update/pinned_apk_provider.h"

#include <nlohmann/json.hpp>
#include <string>
#include <utility>

#include "compat/guest_abi.h"
#include "update/compatibility_catalog.h"
#include "update/payload_integrity.h"

extern "C" {
char* melon_pin_load(const char* document_json, const char* version_name,
                     uint64_t version_code, const char* abi);
void melon_pin_free_string(char* text);
}

namespace melon::update {
namespace {

const std::vector<std::string> kDownloadHosts = {
    "github.com", "release-assets.githubusercontent.com",
    "objects.githubusercontent.com"};

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_pin_free_string(text);
  return result;
}

bool MatchesArchive(const std::filesystem::path& path,
                    const PinnedApkArchive& archive) {
  std::error_code error;
  return std::filesystem::is_regular_file(
             std::filesystem::symlink_status(path, error)) &&
         std::filesystem::file_size(path, error) == archive.size && !error &&
         HashRegularFile(path) == archive.sha256;
}

}  // namespace

PinnedApkSource LoadPinnedApkSource(const std::filesystem::path& manifest,
                                    const ProviderVersion& version,
                                    std::string_view abi) {
  PinnedApkSource result;
  if (!version) {
    result.error = "invalid pinned APK version";
    return result;
  }
  std::string error;
  const auto document = ReadCompatibilityCatalog(manifest, &error);
  if (document.is_null()) {
    result.error =
        "pinned APK source manifest is unavailable or invalid: " + error;
    return result;
  }
  const std::string abi_text(abi);
  const std::string contents = TakeString(melon_pin_load(
      document.dump().c_str(), version.version_name.c_str(),
      version.version_code, abi_text.c_str()));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "pinned APK source has invalid identity or archives";
    return result;
  }
  result.build_id = blob.value("build_id", std::string());
  result.error = blob.value("error", std::string());
  if (blob.contains("archives") && blob["archives"].is_array()) {
    for (const auto& item : blob["archives"]) {
      PinnedApkArchive archive;
      archive.filename = item.value("filename", std::string());
      archive.url = item.value("url", std::string());
      archive.sha256 = item.value("sha256", std::string());
      archive.size = item.value("size", std::size_t{0});
      if (!IsTrustedHttpsUrl(archive.url, kDownloadHosts)) {
        result.error = "pinned APK archive has an invalid name, URL, or digest";
        return result;
      }
      result.archives.push_back(std::move(archive));
    }
  }
  return result;
}

PinnedApkProvider::PinnedApkProvider(std::filesystem::path manifest,
                                     Downloader download)
    : manifest_(std::move(manifest)), download_(std::move(download)) {}

ProviderVersion PinnedApkProvider::CheckLatest() const {
  return {{}, 0, "pinned APK sources do not provide version discovery"};
}

ProviderDownloadResult PinnedApkProvider::DownloadExact(
    const ProviderVersion& version, const std::filesystem::path& directory,
    int progress_fd) const {
  ProviderDownloadResult result;
  result.source = name();
  const auto source = LoadPinnedApkSource(manifest_, version, compat::kGuestAbi);
  if (!source) {
    result.error = source.error;
    return result;
  }
  for (const auto& archive : source.archives) {
    const auto destination = directory / archive.filename;
    if (!MatchesArchive(destination, archive)) {
      std::error_code error;
      std::filesystem::remove(destination, error);
      if (error) {
        result.error = "cannot replace cached APK: " + error.message();
        return result;
      }
      HttpTransferRequest request;
      request.url = archive.url;
      request.allowed_hosts = kDownloadHosts;
      request.maximum_bytes = archive.size;
      request.transfer_timeout_ms = 0;
      const auto downloaded = download_(request, destination, progress_fd);
      if (!downloaded) {
        result.error = downloaded.error;
        return result;
      }
      if (!MatchesArchive(destination, archive)) {
        std::filesystem::remove(destination, error);
        result.error = archive.filename +
                       " does not match the pinned SHA-256 or size";
        return result;
      }
    }
    result.archives.push_back(destination);
  }
  return result;
}

}  // namespace melon::update
