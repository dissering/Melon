#ifndef MELON_RUNTIME_SYSTEM_PROXY_H_
#define MELON_RUNTIME_SYSTEM_PROXY_H_

#include <optional>
#include <string>
#include <vector>

#include "runtime/runtime_config.h"

namespace melon {
namespace runtime {

struct SystemProxyResult {
  std::optional<NetworkProxyConfig> proxy;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

SystemProxyResult SelectSystemProxy(
    const std::vector<std::string>& candidates);

SystemProxyResult ResolveSystemProxy();

}
}

#endif
