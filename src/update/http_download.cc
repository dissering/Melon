#include "update/http_download.h"

#include <curl/curl.h>
#include <nlohmann/json.hpp>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <unistd.h>

#include <array>
#include <cerrno>
#include <charconv>
#include <chrono>
#include <cstring>
#include <ctime>
#include <limits>
#include <memory>
#include <mutex>
#include <string>

#include "compat/host_ca_bundle.h"
#include "update/file_lock.h"
#include "update/payload_integrity.h"
#include "update/state_file.h"

extern "C" {
char* melon_http_is_trusted(const char* url, const char* hosts_json,
                            char** err_out);
char* melon_http_url_host(const char* url);
char* melon_http_status_failure(const char* action, const char* url,
                                int64_t status_code);
int melon_http_retryable_transport(int code);
int melon_http_retryable_status(int64_t status);
int melon_http_redirect_status(int64_t status);
char* melon_http_describe_failure(int code, const char* message);
char* melon_http_rate(int64_t bytes, int64_t elapsed_ms);
char* melon_http_progress_message(const char* label, int64_t resumed_bytes,
                                  int64_t expected, int64_t now,
                                  int64_t elapsed_ms, int started,
                                  int64_t reported_bytes);
char* melon_http_header_line(const char* state_json, const unsigned char* line,
                             size_t line_len, size_t write_state_addr,
                             void* write_state_ctx);
void melon_http_free_string(char* text);
int melon_http_strong_etag(const char* value);
}

namespace melon::update {
namespace {

std::once_flag g_curl_once;
CURLcode g_curl_status = CURLE_FAILED_INIT;

void InitialiseCurl() { g_curl_status = curl_global_init(CURL_GLOBAL_DEFAULT); }

std::string TakeHttpString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_http_free_string(text);
  return result;
}

struct CurlHandleDeleter {
  void operator()(CURL* handle) const {
    if (handle != nullptr) curl_easy_cleanup(handle);
  }
};

struct CurlHeadersDeleter {
  void operator()(curl_slist* headers) const {
    if (headers != nullptr) curl_slist_free_all(headers);
  }
};

bool RedirectStatus(long status) {
  return melon_http_redirect_status(status) != 0;
}

bool RetryableTransport(CURLcode status) {
  return melon_http_retryable_transport(static_cast<int>(status)) != 0;
}

bool RetryableStatus(long status) {
  return melon_http_retryable_status(status) != 0;
}

void Sleep(long milliseconds) {
  if (milliseconds <= 0) return;
  struct timespec delay = {milliseconds / 1000,
                           (milliseconds % 1000) * 1000000L};
  while (nanosleep(&delay, &delay) != 0 && errno == EINTR) {
  }
}

void PublishMessage(int descriptor, const std::string& message) {
  if (descriptor < 0) return;
  const std::string packet = "P" + message;
  (void)send(descriptor, packet.data(), packet.size(), MSG_NOSIGNAL);
}

constexpr curl_off_t kMebibyte = 1024 * 1024;

struct TransferProgress {
  int descriptor = -1;
  std::string label;
  curl_off_t resumed_bytes = 0;
  std::chrono::steady_clock::time_point reported_at{};
  curl_off_t reported_bytes = 0;
  bool started = false;
};

// Refreshed once a second: a dialog that only moves every 64 MiB looks frozen.
int ReportTransferProgress(void* opaque, curl_off_t expected, curl_off_t now,
                           curl_off_t, curl_off_t) {
  auto* progress = static_cast<TransferProgress*>(opaque);
  if (progress == nullptr || progress->descriptor < 0) return 0;
  const auto moment = std::chrono::steady_clock::now();
  const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(
      moment - progress->reported_at);
  const std::string contents = TakeHttpString(melon_http_progress_message(
      progress->label.c_str(), progress->resumed_bytes, expected, now,
      elapsed.count(), progress->started ? 1 : 0, progress->reported_bytes));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object() ||
      !blob.value("report", false)) {
    return 0;
  }
  progress->started = true;
  progress->reported_at = moment;
  progress->reported_bytes = blob.value("reported_bytes", int64_t{0});
  PublishMessage(progress->descriptor,
                 blob.value("message", std::string()));
  return 0;
}

struct BytesWriter {
  std::string* output = nullptr;
  std::size_t maximum = 0;
  bool exceeded = false;
};

std::size_t WriteBytes(char* data, std::size_t size, std::size_t count,
                       void* opaque) {
  auto* writer = static_cast<BytesWriter*>(opaque);
  if (writer == nullptr || writer->output == nullptr || data == nullptr ||
      (count != 0 && size > std::numeric_limits<std::size_t>::max() / count)) {
    return 0;
  }
  const std::size_t bytes = size * count;
  if (bytes > writer->maximum ||
      writer->output->size() > writer->maximum - bytes) {
    writer->exceeded = true;
    return 0;
  }
  writer->output->append(data, bytes);
  return bytes;
}

struct DownloadHeaders {
  long status = 0;
  std::string etag;
  std::string encoding;
  std::string range;
  std::string expected_etag;
  std::string url;
  std::filesystem::path state_path;
  std::size_t offset = 0;
  std::size_t maximum = 0;
  std::size_t total = 0;
  bool restart = false;
  bool failed = false;
  bool complete = false;
};

extern "C" int HttpWriteStateTrampoline(const char* path,
                                        const char* text, void* /*ctx*/) {
  return WriteStateFile(path != nullptr ? path : std::filesystem::path(),
                        nlohmann::json::parse(text != nullptr ? text : "",
                                              nullptr, false))
             ? 1
             : 0;
}

nlohmann::json DownloadHeadersJson(const DownloadHeaders& headers) {
  return {{"status", headers.status},
          {"etag", headers.etag},
          {"encoding", headers.encoding},
          {"range", headers.range},
          {"expected_etag", headers.expected_etag},
          {"url", headers.url},
          {"state_path", headers.state_path.string()},
          {"offset", headers.offset},
          {"maximum", headers.maximum},
          {"total", headers.total},
          {"restart", headers.restart},
          {"failed", headers.failed},
          {"complete", headers.complete}};
}

void DownloadHeadersFromJson(const nlohmann::json& json,
                             DownloadHeaders* headers) {
  headers->status = json.value("status", int64_t{0});
  headers->etag = json.value("etag", std::string());
  headers->encoding = json.value("encoding", std::string());
  headers->range = json.value("range", std::string());
  headers->expected_etag = json.value("expected_etag", std::string());
  headers->url = json.value("url", std::string());
  headers->state_path = json.value("state_path", std::string());
  headers->offset = json.value("offset", std::size_t{0});
  headers->maximum = json.value("maximum", std::size_t{0});
  headers->total = json.value("total", std::size_t{0});
  headers->restart = json.value("restart", false);
  headers->failed = json.value("failed", false);
  headers->complete = json.value("complete", false);
}

std::size_t ReadDownloadHeaders(char* data, std::size_t size, std::size_t count,
                                void* opaque) {
  if (count != 0 && size > std::numeric_limits<std::size_t>::max() / count)
    return 0;
  const std::size_t bytes = size * count;
  auto* headers = static_cast<DownloadHeaders*>(opaque);
  size_t write_state_address = 0;
  {
    auto function = &HttpWriteStateTrampoline;
    std::memcpy(&write_state_address, &function, sizeof(write_state_address));
  }
  const std::string contents = TakeHttpString(melon_http_header_line(
      DownloadHeadersJson(*headers).dump().c_str(),
      reinterpret_cast<const unsigned char*>(data), bytes, write_state_address,
      nullptr));
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) return 0;
  if (blob.contains("state") && blob["state"].is_object()) {
    DownloadHeadersFromJson(blob["state"], headers);
  }
  return static_cast<std::size_t>(blob.value("consumed", int64_t{0}));
}

struct FileWriter {
  int descriptor = -1;
  std::size_t maximum = 0;
  // Includes any resumed prefix, so the limit covers the whole file.
  std::size_t written = 0;
  // Null while resuming; the digest is then taken in one pass at the end.
  FileDigest* sha256 = nullptr;
  bool exceeded = false;
  bool write_failed = false;
  bool hash_failed = false;
  const DownloadHeaders* headers = nullptr;
};

std::size_t WriteFileBytes(char* data, std::size_t size, std::size_t count,
                           void* opaque) {
  auto* writer = static_cast<FileWriter*>(opaque);
  if (writer == nullptr || writer->descriptor < 0 || data == nullptr ||
      (count != 0 && size > std::numeric_limits<std::size_t>::max() / count)) {
    return 0;
  }
  const std::size_t bytes = size * count;
  if (writer->headers != nullptr && writer->headers->status != 200 &&
      writer->headers->status != 206)
    return bytes;
  if (bytes > writer->maximum || writer->written > writer->maximum - bytes) {
    writer->exceeded = true;
    return 0;
  }
  std::size_t offset = 0;
  while (offset < bytes) {
    const ssize_t result =
        write(writer->descriptor, data + offset, bytes - offset);
    if (result <= 0) {
      if (result < 0 && errno == EINTR) continue;
      writer->write_failed = true;
      return 0;
    }
    offset += static_cast<std::size_t>(result);
  }
  if (writer->sha256 != nullptr) {
    if (!writer->sha256->Update(data, bytes)) {
      writer->hash_failed = true;
      return 0;
    }
  }
  writer->written += bytes;
  return bytes;
}

bool SetCaBundle(CURL* handle, const HttpTransferRequest& request) {
  const std::string ca_bundle = request.ca_bundle.empty()
                                    ? compat::FindHostCaBundle()
                                    : request.ca_bundle.string();
  return ca_bundle.empty() ||
         curl_easy_setopt(handle, CURLOPT_CAINFO, ca_bundle.c_str()) == CURLE_OK;
}

bool Configure(CURL* handle, const HttpTransferRequest& request,
               std::string_view url, curl_slist* headers,
               std::array<char, CURL_ERROR_SIZE>* error_buffer) {
  return curl_easy_setopt(handle, CURLOPT_URL, std::string(url).c_str()) ==
             CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_HTTPGET, 1L) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_FOLLOWLOCATION, 0L) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_PROTOCOLS_STR, "https") == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_REDIR_PROTOCOLS_STR, "https") ==
             CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_NOSIGNAL, 1L) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_CONNECTTIMEOUT_MS,
                          request.connect_timeout_ms) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_TIMEOUT_MS,
                          request.transfer_timeout_ms) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_LOW_SPEED_LIMIT,
                          request.low_speed_bytes_per_second) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_LOW_SPEED_TIME,
                          request.low_speed_seconds) == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_ACCEPT_ENCODING, "") == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_USERAGENT,
                          "Melon-native-updater/1") == CURLE_OK &&
         curl_easy_setopt(handle, CURLOPT_ERRORBUFFER, error_buffer->data()) ==
             CURLE_OK &&
         SetCaBundle(handle, request) &&
         (headers == nullptr ||
          curl_easy_setopt(handle, CURLOPT_HTTPHEADER, headers) == CURLE_OK);
}

std::unique_ptr<curl_slist, CurlHeadersDeleter> BuildHeaders(
    const std::vector<std::string>& values, std::string* error) {
  curl_slist* list = nullptr;
  for (const std::string& value : values) {
    curl_slist* next = curl_slist_append(list, value.c_str());
    if (next == nullptr) {
      curl_slist_free_all(list);
      *error = "cannot allocate HTTP request headers";
      return {};
    }
    list = next;
  }
  return std::unique_ptr<curl_slist, CurlHeadersDeleter>(list);
}

std::string RedirectUrl(CURL* handle) {
  char* value = nullptr;
  if (curl_easy_getinfo(handle, CURLINFO_REDIRECT_URL, &value) != CURLE_OK ||
      value == nullptr) {
    return {};
  }
  return value;
}

std::string CurlFailure(CURLcode status,
                        const std::array<char, CURL_ERROR_SIZE>& buffer) {
  return DescribeCurlFailure(status, buffer[0] != '\0'
                                         ? std::string_view(buffer.data())
                                         : curl_easy_strerror(status));
}

std::string UrlHost(std::string_view url) {
  return TakeHttpString(
      melon_http_url_host(std::string(url).c_str()));
}

// Provider outages are the most common first-run failure, so the host that
// rejected the transfer belongs in the message the user actually reads.
std::string StatusFailure(std::string_view action, std::string_view url,
                          long status_code) {
  return TakeHttpString(melon_http_status_failure(
      std::string(action).c_str(), std::string(url).c_str(), status_code));
}

HttpBytesResult DownloadBytesAttempt(const HttpTransferRequest& request,
                                     bool* retryable) {
  HttpBytesResult result;
  std::string current = request.url;
  for (int redirect = 0; redirect <= request.maximum_redirects; ++redirect) {
    std::unique_ptr<CURL, CurlHandleDeleter> handle(curl_easy_init());
    if (!handle) {
      result.error = "curl_easy_init failed";
      return result;
    }
    auto headers = BuildHeaders(request.headers, &result.error);
    if (!request.headers.empty() && !headers) return result;
    std::array<char, CURL_ERROR_SIZE> error_buffer{};
    if (!Configure(handle.get(), request, current, headers.get(),
                   &error_buffer)) {
      result.error = "cannot configure HTTPS request";
      return result;
    }
    result.bytes.clear();
    BytesWriter writer{&result.bytes, request.maximum_bytes, false};
    curl_easy_setopt(handle.get(), CURLOPT_WRITEFUNCTION, WriteBytes);
    curl_easy_setopt(handle.get(), CURLOPT_WRITEDATA, &writer);
    const CURLcode status = curl_easy_perform(handle.get());
    if (status != CURLE_OK) {
      result.error = writer.exceeded ? "HTTPS response exceeds its size limit"
                                     : CurlFailure(status, error_buffer);
      *retryable = !writer.exceeded && RetryableTransport(status);
      return result;
    }
    curl_easy_getinfo(handle.get(), CURLINFO_RESPONSE_CODE,
                      &result.status_code);
    if (RedirectStatus(result.status_code)) {
      const std::string next = RedirectUrl(handle.get());
      if (next.empty() || redirect == request.maximum_redirects ||
          !IsTrustedHttpsUrl(next, request.allowed_hosts, &result.error)) {
        if (result.error.empty()) result.error = "invalid HTTPS redirect";
        return result;
      }
      current = next;
      continue;
    }
    if (result.status_code < 200 || result.status_code >= 300) {
      result.error = StatusFailure("request", current, result.status_code);
      *retryable = RetryableStatus(result.status_code);
      return result;
    }
    result.final_url = current;
    return result;
  }
  result.error = "too many HTTPS redirects";
  return result;
}

// Leaves the transferred bytes in `temporary`: they survive a retryable
// failure so the next attempt resumes instead of pulling the archive again.
bool StrongEtag(std::string_view value) {
  return melon_http_strong_etag(std::string(value).c_str()) != 0;
}

HttpDownloadResult DownloadFileAttempt(const HttpTransferRequest& request,
                                       const std::filesystem::path& temporary,
                                       int progress_fd, bool* retryable) {
  HttpDownloadResult result;
  std::error_code filesystem_error;
  const std::filesystem::path state_path = temporary.string() + ".json";
  const auto state = ReadStateFile(state_path);
  std::string etag;
  if (state.is_object() && state.contains("url") &&
      state["url"] == request.url && state.contains("etag") &&
      state["etag"].is_string()) {
    etag = state["etag"].get<std::string>();
  }
  std::uintmax_t existing =
      std::filesystem::file_size(temporary, filesystem_error);
  if (filesystem_error || existing > request.maximum_bytes ||
      !StrongEtag(etag)) {
    std::filesystem::remove(temporary, filesystem_error);
    std::filesystem::remove(state_path, filesystem_error);
    existing = 0;
    etag.clear();
  }
  TransferProgress progress;
  progress.descriptor = progress_fd;
  progress.label = request.progress_label;
  progress.resumed_bytes = static_cast<curl_off_t>(existing);
  std::string current = request.url;
  for (int redirect = 0; redirect <= request.maximum_redirects; ++redirect) {
    const bool resuming = existing > 0;
    const int descriptor =
        open(temporary.c_str(),
             O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW |
                 (resuming ? 0 : O_TRUNC),
             0600);
    if (descriptor < 0) {
      result.error = "cannot create temporary download: " +
                     std::string(std::strerror(errno));
      return result;
    }
    if (resuming && lseek(descriptor, 0, SEEK_END) < 0) {
      close(descriptor);
      std::filesystem::remove(temporary, filesystem_error);
      result.error = "cannot resume temporary download: " +
                     std::string(std::strerror(errno));
      return result;
    }
    std::unique_ptr<CURL, CurlHandleDeleter> handle(curl_easy_init());
    std::vector<std::string> header_values = request.headers;
    if (resuming) header_values.push_back("If-Range: " + etag);
    auto headers = BuildHeaders(header_values, &result.error);
    if (!handle || (!header_values.empty() && !headers)) {
      close(descriptor);
      std::filesystem::remove(temporary, filesystem_error);
      if (result.error.empty()) result.error = "curl_easy_init failed";
      return result;
    }
    std::array<char, CURL_ERROR_SIZE> error_buffer{};
    if (!Configure(handle.get(), request, current, headers.get(),
                   &error_buffer)) {
      close(descriptor);
      std::filesystem::remove(temporary, filesystem_error);
      result.error = "cannot configure HTTPS download";
      return result;
    }
    FileDigest sha256;
    if (!resuming && !sha256.valid()) {
      close(descriptor);
      std::filesystem::remove(temporary, filesystem_error);
      result.error = "cannot initialize sha256 digest";
      return result;
    }
    DownloadHeaders response;
    response.expected_etag = etag;
    response.url = request.url;
    response.state_path = state_path;
    response.offset = existing;
    response.maximum = request.maximum_bytes;
    FileWriter writer{descriptor,
                      request.maximum_bytes,
                      static_cast<std::size_t>(existing),
                      resuming ? nullptr : &sha256,
                      false,
                      false,
                      false,
                      &response};
    curl_easy_setopt(handle.get(), CURLOPT_ACCEPT_ENCODING, "identity");
    curl_easy_setopt(handle.get(), CURLOPT_SUPPRESS_CONNECT_HEADERS, 1L);
    curl_easy_setopt(handle.get(), CURLOPT_HEADERFUNCTION, ReadDownloadHeaders);
    curl_easy_setopt(handle.get(), CURLOPT_HEADERDATA, &response);
    curl_easy_setopt(handle.get(), CURLOPT_WRITEFUNCTION, WriteFileBytes);
    curl_easy_setopt(handle.get(), CURLOPT_WRITEDATA, &writer);
    curl_easy_setopt(handle.get(), CURLOPT_NOPROGRESS,
                     progress_fd < 0 ? 1L : 0L);
    curl_easy_setopt(handle.get(), CURLOPT_XFERINFOFUNCTION,
                     ReportTransferProgress);
    curl_easy_setopt(handle.get(), CURLOPT_XFERINFODATA, &progress);
    if (resuming) {
      curl_easy_setopt(handle.get(), CURLOPT_RANGE,
                       (std::to_string(existing) + "-").c_str());
    }
    const CURLcode status = curl_easy_perform(handle.get());
    long http_status = 0;
    curl_easy_getinfo(handle.get(), CURLINFO_RESPONSE_CODE, &http_status);
    const bool synced = fsync(descriptor) == 0;
    close(descriptor);
    if (synced && RetryableStatus(http_status)) {
      result.error = StatusFailure("download", current, http_status);
      *retryable = true;
      return result;
    }
    if (RedirectStatus(http_status)) {
      const std::string next = RedirectUrl(handle.get());
      if (next.empty() || redirect == request.maximum_redirects ||
          !IsTrustedHttpsUrl(next, request.allowed_hosts, &result.error)) {
        std::filesystem::remove(temporary, filesystem_error);
        if (result.error.empty()) result.error = "invalid HTTPS redirect";
        return result;
      }
      current = next;
      continue;
    }
    if (response.restart || (resuming && status == CURLE_RANGE_ERROR)) {
      std::filesystem::remove(temporary, filesystem_error);
      std::filesystem::remove(state_path, filesystem_error);
      result.error = "HTTPS download must restart with a complete archive";
      *retryable = true;
      return result;
    }
    if (status != CURLE_OK || writer.write_failed || writer.hash_failed ||
        response.failed || !synced) {
      if (writer.hash_failed) {
        result.error = "cannot compute SHA-256 digest during download";
      } else if (writer.exceeded) {
        result.error = "HTTPS download exceeds its size limit";
      } else if (writer.write_failed || response.failed || !synced) {
        result.error = "cannot persist HTTPS download";
      } else {
        result.error = CurlFailure(status, error_buffer);
        *retryable = RetryableTransport(status);
      }
      if (!*retryable) std::filesystem::remove(temporary, filesystem_error);
      return result;
    }
    if ((http_status != 200 && http_status != 206) || writer.written == 0) {
      result.error = StatusFailure("download", current, http_status);
      *retryable = RetryableStatus(http_status);
      if (!*retryable) std::filesystem::remove(temporary, filesystem_error);
      return result;
    }
    if (http_status == 206 && writer.written != response.total) {
      result.error = "HTTPS download has an incomplete content range";
      *retryable = true;
      return result;
    }
    result.bytes_written = writer.written;
    result.sha256 = resuming ? HashRegularFile(temporary, &result.error)
                             : sha256.FinalHex();
    if (result.sha256.empty()) {
      std::filesystem::remove(temporary, filesystem_error);
      if (result.error.empty()) {
        result.error = "cannot finalize SHA-256 digest of downloaded file";
      }
      return result;
    }
    result.final_url = current;
    return result;
  }
  std::filesystem::remove(temporary, filesystem_error);
  result.error = "too many HTTPS redirects";
  return result;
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
  if (request.maximum_bytes == 0 ||
      !IsTrustedHttpsUrl(request.url, request.allowed_hosts, &result.error)) {
    if (result.error.empty()) result.error = "HTTP byte limit is zero";
    return result;
  }
  std::call_once(g_curl_once, InitialiseCurl);
  if (g_curl_status != CURLE_OK) {
    result.error = curl_easy_strerror(g_curl_status);
    return result;
  }
  const int attempts =
      request.maximum_attempts > 0 ? request.maximum_attempts : 1;
  for (int attempt = 1;; ++attempt) {
    bool retryable = false;
    result = DownloadBytesAttempt(request, &retryable);
    if (result || !retryable || attempt >= attempts) return result;
    Sleep(request.retry_delay_ms * attempt);
  }
}

HttpDownloadResult DownloadFile(const HttpTransferRequest& request,
                                const std::filesystem::path& destination,
                                int progress_fd) {
  HttpDownloadResult result;
  if (request.maximum_bytes == 0 ||
      !IsTrustedHttpsUrl(request.url, request.allowed_hosts, &result.error)) {
    if (result.error.empty()) result.error = "HTTP byte limit is zero";
    return result;
  }
  std::call_once(g_curl_once, InitialiseCurl);
  if (g_curl_status != CURLE_OK) {
    result.error = curl_easy_strerror(g_curl_status);
    return result;
  }
  std::error_code filesystem_error;
  std::filesystem::create_directories(destination.parent_path(),
                                      filesystem_error);
  if (filesystem_error) {
    result.error = "cannot create download directory";
    return result;
  }
  const std::filesystem::path temporary = destination.string() + ".part";
  const std::filesystem::path state_path = temporary.string() + ".json";
  struct DownloadLock {
    int descriptor;
    ~DownloadLock() {
      if (descriptor >= 0) close(descriptor);
    }
  } lock{open((destination.string() + ".lock").c_str(),
              O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600)};
  std::string lock_error = "cannot open HTTPS download lock";
  if (lock.descriptor < 0 ||
      !LockExclusiveWithin(lock.descriptor, std::chrono::minutes(10),
                           "Roblox download lock", &lock_error)) {
    result.error = lock_error;
    return result;
  }
  const int attempts =
      request.maximum_attempts > 0 ? request.maximum_attempts : 1;
  for (int attempt = 1;; ++attempt) {
    bool retryable = false;
    result = DownloadFileAttempt(request, temporary, progress_fd, &retryable);
    if (result) break;
    if (!retryable || attempt >= attempts) {
      if (!retryable) {
        std::filesystem::remove(temporary, filesystem_error);
        std::filesystem::remove(state_path, filesystem_error);
      }
      return result;
    }
    PublishMessage(progress_fd,
                   "Retrying " + request.progress_label + " download...");
    Sleep(request.retry_delay_ms * attempt);
  }
  std::filesystem::rename(temporary, destination, filesystem_error);
  if (filesystem_error) {
    result.error = "cannot publish completed download";
  } else {
    std::filesystem::remove(state_path, filesystem_error);
  }
  return result;
}

}  // namespace melon::update
