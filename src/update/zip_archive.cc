// SPDX-License-Identifier: Apache-2.0

// ZIP listing/reading/extraction lives in the Rust zip-archive crate
// (crates/zip-archive, pure-Rust zip reader); this file is the thin
// C++ wrapper behind the unchanged header API. (The former libminizip
// dependency is gone.)
#include "update/zip_archive.h"

#include <cstdlib>
#include <string>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_zip_list(const char* path, size_t maximum_entries);
int melon_zip_read(const char* path, const char* entry, size_t maximum_bytes,
                   unsigned char** out_ptr, size_t* out_len,
                   char** err_out);
int melon_zip_extract_entry(const char* path, const char* entry,
                            const char* destination, size_t maximum_bytes,
                            char** err_out);
int melon_zip_extract_prefix(const char* path, const char* prefix,
                             const char* destination,
                             size_t maximum_total_bytes, size_t* files_out,
                             char** err_out);
int melon_zip_is_safe_path(const char* path);
void melon_zip_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_zip_free_string(text);
  return result;
}

bool TakeError(char* error_message, std::string* error) {
  if (error_message == nullptr) return false;
  if (error != nullptr) *error = error_message;
  melon_zip_free_string(error_message);
  return true;
}

}  // namespace

bool IsSafeArchivePath(std::string_view path) {
  return melon_zip_is_safe_path(std::string(path).c_str()) != 0;
}

ZipListResult ListZipEntries(const std::filesystem::path& archive_path,
                             std::size_t maximum_entries) {
  ZipListResult result;
  const std::string contents =
      TakeString(melon_zip_list(archive_path.c_str(), maximum_entries));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "ZIP archive has an invalid or excessive entry count";
    return result;
  }
  result.error = blob.value("error", std::string());
  if (blob.contains("entries") && blob["entries"].is_array()) {
    for (const auto& item : blob["entries"]) {
      ZipEntry entry;
      entry.name = item.value("name", std::string());
      entry.uncompressed_size =
          item.value("uncompressed_size", std::uint64_t{0});
      entry.directory = item.value("directory", false);
      entry.symbolic_link = item.value("symbolic_link", false);
      result.entries.push_back(std::move(entry));
    }
  }
  return result;
}

ZipReadResult ReadZipEntry(const std::filesystem::path& archive_path,
                           std::string_view entry, std::size_t maximum_bytes) {
  ZipReadResult result;
  const std::string name(entry);
  unsigned char* out = nullptr;
  size_t out_len = 0;
  char* error_message = nullptr;
  if (melon_zip_read(archive_path.c_str(), name.c_str(), maximum_bytes, &out,
                     &out_len, &error_message) == 0) {
    TakeError(error_message, &result.error);
    if (result.error.empty()) result.error = "cannot decompress ZIP entry";
    return result;
  }
  if (out != nullptr && out_len > 0) {
    result.bytes.assign(reinterpret_cast<const char*>(out), out_len);
  }
  std::free(out);
  return result;
}

bool ExtractZipEntry(const std::filesystem::path& archive_path,
                     std::string_view entry,
                     const std::filesystem::path& destination,
                     std::size_t maximum_bytes, std::string* error) {
  const std::string name(entry);
  char* error_message = nullptr;
  if (melon_zip_extract_entry(archive_path.c_str(), name.c_str(),
                              destination.c_str(), maximum_bytes,
                              &error_message) != 0) {
    return true;
  }
  if (!TakeError(error_message, error) && error != nullptr) {
    *error = "cannot decompress ZIP entry";
  }
  return false;
}

bool ExtractZipPrefix(const std::filesystem::path& archive_path,
                      std::string_view prefix,
                      const std::filesystem::path& destination,
                      std::size_t maximum_total_bytes,
                      std::size_t* extracted_files, std::string* error) {
  const std::string prefix_text(prefix);
  size_t files = 0;
  char* error_message = nullptr;
  if (melon_zip_extract_prefix(archive_path.c_str(), prefix_text.c_str(),
                               destination.c_str(), maximum_total_bytes,
                               &files, &error_message) != 0) {
    if (extracted_files != nullptr) *extracted_files = files;
    return true;
  }
  if (!TakeError(error_message, error) && error != nullptr) {
    *error = "cannot decompress ZIP entry";
  }
  return false;
}

}  // namespace melon::update
