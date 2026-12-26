#ifndef MELON_GRAPHICS_CHROME_TRACE_WRITER_H_
#define MELON_GRAPHICS_CHROME_TRACE_WRITER_H_

#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <initializer_list>
#include <memory>
#include <mutex>
#include <string>
#include <thread>

namespace melon {
namespace graphics {

inline constexpr char kProfileTraceEnvironment[] = "MELON_PROFILE_TRACE";

struct TraceArg {
  const char* key;
  std::int64_t value;
};

std::uint64_t TraceClockNanos();
std::uint64_t TraceThreadCpuNanos();
std::uint64_t TraceProcessCpuNanos();

struct FrameCpuSample {
  double process_ms = 0;
  bool has_thread = false;
  double thread_ms = 0;
};

class FrameCpuSampler final {
 public:
  bool Sample(std::uint64_t thread_id, std::uint64_t thread_cpu_ns,
              std::uint64_t process_cpu_ns, FrameCpuSample* sample);

 private:
  std::mutex mutex_;
  bool has_previous_ = false;
  std::uint64_t previous_thread_id_ = 0;
  std::uint64_t previous_thread_cpu_ns_ = 0;
  std::uint64_t previous_process_cpu_ns_ = 0;
};

class ChromeTraceWriter final {
 public:
  static std::unique_ptr<ChromeTraceWriter> Open(
      const std::filesystem::path& path, std::string* error);

  ~ChromeTraceWriter();
  ChromeTraceWriter(const ChromeTraceWriter&) = delete;
  ChromeTraceWriter& operator=(const ChromeTraceWriter&) = delete;

  void Slice(const char* name, const char* category, std::uint64_t start_ns,
             std::uint64_t end_ns, std::initializer_list<TraceArg> args = {});
  void Slice(const char* name, const char* category, std::uint64_t start_ns,
             std::uint64_t end_ns, const TraceArg* args,
             std::size_t arg_count);
  void Counter(const char* name, std::uint64_t timestamp_ns, double value);

  void Flush();
  void Close();

 private:
  explicit ChromeTraceWriter(std::FILE* file);
  void Append(const char* event, std::size_t size);
  void WriterLoop();
  void WritePending();

  std::FILE* file_;
  const int owner_pid_;
  std::mutex file_mutex_;
  std::string spare_;
  std::mutex mutex_;
  std::condition_variable wake_;
  std::string pending_;
  bool first_event_ = true;
  bool closed_ = false;
  bool stopping_ = false;
  std::thread writer_;
};

ChromeTraceWriter* ActiveProfileTrace();

class TraceScope final {
 public:
  TraceScope(ChromeTraceWriter* writer, const char* name,
             const char* category)
      : writer_(writer),
        name_(name),
        category_(category),
        start_ns_(writer != nullptr ? TraceClockNanos() : 0) {}
  ~TraceScope() {
    if (writer_ != nullptr) {
      writer_->Slice(name_, category_, start_ns_, TraceClockNanos(), args_,
                     arg_count_);
    }
  }
  TraceScope(const TraceScope&) = delete;
  TraceScope& operator=(const TraceScope&) = delete;

  void Arg(const char* key, std::int64_t value) {
    if (writer_ != nullptr && arg_count_ < kMaxArgs) {
      args_[arg_count_++] = {key, value};
    }
  }

 private:
  static constexpr std::size_t kMaxArgs = 4;
  ChromeTraceWriter* writer_;
  const char* name_;
  const char* category_;
  std::uint64_t start_ns_;
  TraceArg args_[kMaxArgs]{};
  std::size_t arg_count_ = 0;
};

}
}

#endif
