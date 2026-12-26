#ifndef MELON_GRAPHICS_DEFERRED_TEARDOWN_H_
#define MELON_GRAPHICS_DEFERRED_TEARDOWN_H_

#include <chrono>
#include <condition_variable>
#include <deque>
#include <functional>
#include <mutex>
#include <thread>

namespace melon::graphics {

class DeferredTeardown final {
 public:
  DeferredTeardown() = default;
  ~DeferredTeardown();

  DeferredTeardown(const DeferredTeardown&) = delete;
  DeferredTeardown& operator=(const DeferredTeardown&) = delete;

  void Post(std::function<void()> work);
  void PostConcurrent(std::function<void()> work);
  bool Busy();
  void Drain();
  bool WaitIdleFor(std::chrono::milliseconds timeout);

 private:
  static constexpr int kMaxConcurrent = 8;

  void Run();
  bool IdleLocked() const {
    return !running_ && queue_.empty() && concurrent_ == 0;
  }

  std::mutex mutex_;
  std::condition_variable ready_;
  std::condition_variable idle_;
  std::deque<std::function<void()>> queue_;
  bool running_ = false;
  int concurrent_ = 0;
  bool stopping_ = false;
  std::thread worker_;
};

}

#endif
