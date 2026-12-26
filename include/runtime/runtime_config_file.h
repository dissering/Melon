#ifndef MELON_RUNTIME_RUNTIME_CONFIG_FILE_H_
#define MELON_RUNTIME_RUNTIME_CONFIG_FILE_H_

#include <filesystem>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/environment.h"
#include "runtime/runtime_config.h"

namespace melon {
namespace runtime {

struct IgnoredConfigKey {
  std::string key;
  std::string reason;
  bool unknown_key = false;
  std::string value;
};

struct RuntimeConfigLoadResult {
  RuntimeConfig config;
  bool file_loaded = false;
  std::string error;
  std::vector<IgnoredConfigKey> ignored;

  explicit operator bool() const { return error.empty(); }
};

RuntimeConfigLoadResult LoadRuntimeConfig(
    const Environment& environment, const std::filesystem::path& config_file);

RuntimeConfigLoadResult LoadRuntimeConfigText(const Environment& environment,
                                              std::string_view text);

bool ExportRuntimeConfigEnvironment(const RuntimeConfig& config,
                                    std::string* error = nullptr);
bool ExportNetworkProxyEnvironment(const RuntimeConfig& config,
                                   std::string* error = nullptr);

}
}

#endif
