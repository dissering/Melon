#ifndef MELON_RUNTIME_MEMORY_LIMIT_H_
#define MELON_RUNTIME_MEMORY_LIMIT_H_

#include <atomic>
#include <cstdint>
#include <string>
#include <string_view>

#include "runtime/owned_pthread.h"

namespace melon {
namespace runtime {

struct ProcessMemoryUsage {
  std::uint64_t resident_bytes = 0;
  std::uint64_t swap_bytes = 0;
  std::uint64_t threads = 0;
  bool valid = false;

  std::uint64_t committed_bytes() const {
    return resident_bytes + swap_bytes;
  }
};

ProcessMemoryUsage ParseProcessStatusMemory(std::string_view status);

ProcessMemoryUsage ReadCurrentProcessMemory();

int CountOpenFileDescriptors();

class MemoryLimitWatchdog final {
 public:
  MemoryLimitWatchdog() = default;
  ~MemoryLimitWatchdog();

  MemoryLimitWatchdog(const MemoryLimitWatchdog&) = delete;
  MemoryLimitWatchdog& operator=(const MemoryLimitWatchdog&) = delete;

  bool Start(std::uint64_t limit_bytes, std::string* error);
  void Stop();

  bool running() const { return running_; }

 private:
  static void* ThreadEntry(void* context);
  void Run();

  std::atomic<bool> stop_requested_{false};
  std::uint64_t limit_bytes_ = 0;
  OwnedPthread worker_;
  bool running_ = false;
};

}
}

#endif
