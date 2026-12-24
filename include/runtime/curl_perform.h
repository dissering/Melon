#ifndef MELON_RUNTIME_CURL_PERFORM_H_
#define MELON_RUNTIME_CURL_PERFORM_H_

#include <curl/curl.h>

#include <atomic>

namespace melon::runtime {

// curl_easy_perform that ends with CURLE_ABORTED_BY_CALLBACK soon after cancel
// is set. curl's own progress callback does not run while connecting.
CURLcode PerformCurl(CURL* curl, const std::atomic<bool>* cancel);

}  // namespace melon::runtime

#endif  // MELON_RUNTIME_CURL_PERFORM_H_
