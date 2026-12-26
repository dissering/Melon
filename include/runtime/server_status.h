#ifndef MELON_RUNTIME_SERVER_STATUS_H_
#define MELON_RUNTIME_SERVER_STATUS_H_

#include <atomic>
#include <functional>
#include <optional>
#include <string>
#include <vector>

#include "runtime/https_json.h"
#include "runtime/server_history.h"

namespace melon::session {

using PostJoin = std::function<std::optional<melon::runtime::HttpsReply>(
    const std::string& url, const std::string& body,
    const std::vector<std::string>& headers, const std::string& csrf_token)>;

bool NeedsServerCheck(const PastServer& server);

std::string CheckedRejoinLink(PastServer server, const PostJoin& post,
                              std::string* answer);

std::string RejoinAfterCheck(const PastServer& server,
                             const std::atomic<bool>* cancel);

}

#endif
