#ifndef MELON_RUNTIME_ROBLOX_PRESENCE_RESOLVER_H_
#define MELON_RUNTIME_ROBLOX_PRESENCE_RESOLVER_H_

#include <cstdint>
#include <memory>
#include <string>

#include "melon/status.h"

namespace melon {
namespace runtime {

class RobloxSecretStore;

struct ResolvedFollowUserPlace {
  int64_t place_id = 0;
  std::string game_instance_id;
};

std::string ReadStoredRoblosecurityCookie(
    std::shared_ptr<RobloxSecretStore> secrets = nullptr);

Status ResolveFollowUserPlace(int64_t user_id, const std::string& auth_cookie,
                              ResolvedFollowUserPlace* out);

}
}

#endif
