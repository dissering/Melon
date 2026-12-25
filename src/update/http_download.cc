// SPDX-License-Identifier: Apache-2.0

// HTTP transfers (trusted-URL checks, curl transfer loops with resume,
// retry/redirect handling, progress reporting) live in the Rust
// http-download crate (crates/http-download), driving libcurl through
// FFI. This file is the thin C++ wrapper behind the unchanged header API.
#include "update/http_download.h"

#include <cstdlib>
#include <cstring>
#include <string>

#include <nlohmann/json.hpp>

extern "C" {
char* melon_http_is_trusted(const char* url, const char* hosts_json,
                            char** err_out);
char* melon_http_describe_failure(int code, const char* message);
int melon_http_download_bytes(const char* input_json, unsigned char** out_ptr,
                              size_t* out_len, char** err_out,
                              int64_t* status_out, char** final_url_out);
char* melon_http_download_file(const char* input_json, const char* destination,
                               int progress_fd);
void melon_http_free_string(char* text);
void melon_http_free_bytes(unsigned char* ptr);
}

namespace melon::update {
namespace {

std::string TakeHttpString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_http_free_string(text);
  return result;
}

nlohmann::json RequestJson(const HttpTransferRequest& request) {
  return {{"url", request.url},
          {"headers", request.headers},
          {"allowed_hosts", request.allowed_hosts},
          {"ca_bundle", request.ca_bundle.string()},
          {"maximum_bytes", request.maximum_bytes},
          {"connect_timeout_ms", request.connect_timeout_ms},
          {"transfer_timeout_ms", request.transfer_timeout_ms},
          {"low_speed_bytes_per_second", request.low_speed_bytes_per_second},
          {"low_speed_seconds", request.low_speed_seconds},
          {"maximum_attempts", request.maximum_attempts},
          {"retry_delay_ms", request.retry_delay_ms},
          {"maximum_redirects", request.maximum_redirects},
          {"progress_label", request.progress_label}};
}

}  // namespace

std::string DescribeCurlFailure(int curl_code, std::string_view message) {
  return TakeHttpString(melon_http_describe_failure(
      curl_code, std::string(message).c_str()));
}

bool IsTrustedHttpsUrl(std::string_view url,
                       const std::vector<std::string>& allowed_hosts,
                       std::string* error) {
  nlohmann::json hosts = nlohmann::json::array();
  for (const std::string& host : allowed_hosts) {
    hosts.push_back(host);
  }
  char* error_message = nullptr;
  if (melon_http_is_trusted(std::string(url).c_str(),
                            hosts.dump().c_str(), &error_message) != 0) {
    melon_http_free_string(error_message);
    return true;
  }
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_http_free_string(error_message);
  } else if (error != nullptr) {
    *error = "URL host is not trusted";
  }
  return false;
}

HttpBytesResult DownloadBytes(const HttpTransferRequest& request) {
  HttpBytesResult result;
  const std::string input = RequestJson(request).dump();
  unsigned char* out_ptr = nullptr;
  size_t out_len = 0;
  char* err_out = nullptr;
  int64_t status = 0;
  char* final_url = nullptr;
  const int ok = melon_http_download_bytes(input.c_str(), &out_ptr, &out_len,
                                           &err_out, &status, &final_url);
  result.status_code = status;
  result.final_url = TakeHttpString(final_url);
  if (ok == 0) {
    result.error = TakeHttpString(err_out);
    if (result.error.empty()) result.error = "HTTP byte limit is zero";
    melon_http_free_bytes(out_ptr);
    return result;
  }
  if (out_ptr != nullptr && out_len > 0) {
    result.bytes.assign(reinterpret_cast<const char*>(out_ptr), out_len);
  }
  melon_http_free_bytes(out_ptr);
  melon_http_free_string(err_out);
  return result;
}

HttpDownloadResult DownloadFile(const HttpTransferRequest& request,
                                const std::filesystem::path& destination,
                                int progress_fd) {
  HttpDownloadResult result;
  const std::string input = RequestJson(request).dump();
  const std::string contents =
      TakeHttpString(melon_http_download_file(input.c_str(),
                                              destination.string().c_str(),
                                              progress_fd));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    result.error = "cannot publish completed download";
    return result;
  }
  result.bytes_written =
      blob.value("bytes_written", std::uint64_t{0});
  result.sha256 = blob.value("sha256", std::string());
  result.final_url = blob.value("final_url", std::string());
  result.error = blob.value("error", std::string());
  return result;
}

}  // namespace melon::update
