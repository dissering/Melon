#ifndef MELON_VR_PERF_H_
#define MELON_VR_PERF_H_

#include <cstdint>
#include <string>
#include <vector>

namespace melon::vr::perf {

bool Enabled();

enum class Stage {
  kFrameCycle,
  kXrWaitFrame,
  kXrBeginFrame,
  kXrLocateViews,
  kSwapchainAcquire,
  kSwapchainWait,
  kCopyRecord,
  kCopySubmit,
  kCopyFenceWait,
  kMirrorPublish,
  kEvidence,
  kControllerSync,
  kDesktopMirror,
  kPresentPrepare,
  kPresentInterval,
  kStageCount,
};

enum class Counter {
  kPresents,
  kFramesBegun,
  kFramesSubmitted,
  kFramesSkipped,
  kSkipShouldRender,
  kSkipPoseInvalid,
  kSkipEyesUnbound,
  kSkipEyeFrameMismatch,
  kSubmits,
  kFenceWaits,
  kMirrorPairs,
  kMirrorDrops,
  kSkipVisibilityLost,
  kReferenceSpaceChanges,
  kVisibilityLost,
  kVisibilityGained,
  kFramesInvalidated,
  kControllerSyncs,
  kCounterCount,
};

const char* StageName(Stage stage);
const char* CounterName(Counter counter);

class Collector {
 public:
  static constexpr std::size_t kReservoir = 4096;
  static constexpr std::uint64_t kIntervalNs = 1'000'000'000ULL;

  void Record(Stage stage, std::uint64_t nanos);
  void Count(Counter counter, std::uint64_t delta = 1);

  void EmitIfDue(std::uint64_t now_ns, const char* context);

  std::uint64_t counter(Counter counter_id) const;
  std::vector<std::uint64_t> Percentiles(Stage stage) const;
  std::size_t Samples(Stage stage) const;
  void Reset();

 private:
  struct StageStat {
    std::vector<std::uint64_t> samples;
    std::size_t head = 0;
    std::size_t count = 0;
    std::uint64_t total_ns = 0;
  };
  StageStat stages_[static_cast<std::size_t>(Stage::kStageCount)]{};
  std::uint64_t counters_[static_cast<std::size_t>(Counter::kCounterCount)]{};
  std::uint64_t last_emit_ns_ = 0;
  std::uint64_t window_start_ns_ = 0;
};

Collector& ProcessCollector();

std::uint64_t NowNs();

}

#endif
