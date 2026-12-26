#ifndef MELON_RUNTIME_CURL_PERFORM_H_
#define MELON_RUNTIME_CURL_PERFORM_H_

#include <curl/curl.h>

#include <atomic>

namespace melon::runtime {

CURLcode PerformCurl(CURL* curl, const std::atomic<bool>* cancel);

}

#endif
