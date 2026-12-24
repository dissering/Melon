#ifndef MELON_RUNTIME_LIVE_CONFIG_H_
#define MELON_RUNTIME_LIVE_CONFIG_H_

#include <cstdint>
#include <filesystem>
#include <memory>
#include <optional>

#include "runtime/environment.h"
#include "runtime/runtime_config.h"
#include "runtime/runtime_config_file.h"

namespace melon::runtime {

struct LiveConfigStamp {
  std::int64_t seconds = 0;
  std::int64_t nanoseconds = 0;
  std::int64_t size = -1;
  std::uint64_t inode = 0;
  bool operator==(const LiveConfigStamp& other) const {
    return seconds == other.seconds && nanoseconds == other.nanoseconds &&
           size == other.size && inode == other.inode;
  }
};

LiveConfigStamp LiveConfigStampOf(const std::filesystem::path& file);

// Take before launch exports settings to the environment, or they outrank saves.
std::shared_ptr<const Environment> CopyProcessEnvironment();

struct LiveConfigChange {
  RuntimeConfig before;
  RuntimeConfig after;
};

bool SameDiscordDisplay(const DiscordRpcConfig& a, const DiscordRpcConfig& b);

class LiveConfigReloader final {
 public:
  LiveConfigReloader(std::filesystem::path file,
                     std::shared_ptr<const Environment> environment,
                     const RuntimeConfig& launched,
                     const LiveConfigStamp& written);

  std::optional<LiveConfigChange> Poll();

 private:
  std::filesystem::path file_;
  std::shared_ptr<const Environment> environment_;
  RuntimeConfig current_;
  LiveConfigStamp written_;
};

}  // namespace melon::runtime

#endif
