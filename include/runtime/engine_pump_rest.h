#ifndef MELON_RUNTIME_ENGINE_PUMP_REST_H_
#define MELON_RUNTIME_ENGINE_PUMP_REST_H_

#include <cstdint>

namespace melon::runtime {

inline constexpr uint64_t kEnginePumpRestNs = 100'000;
inline constexpr uint64_t kEnginePumpTimerSlackNs = 10'000;
inline constexpr uint64_t kShallowWakeNs = 50'000;

enum class EnginePumpRestMode { kSleep, kTpause, kSpin, kMwaitx };

const char* EnginePumpRestModeName(EnginePumpRestMode mode);

struct EnginePumpRestInputs {
  bool governor_performance = false;
  bool cpu_has_waitpkg = false;
  const char* override = nullptr;
  bool cpu_has_mwaitx = false;
};

EnginePumpRestMode ChooseEnginePumpRestMode(const EnginePumpRestInputs& inputs);

bool CpuGovernorIsPerformance(const char* path);

bool CpuHasWaitPkg();
bool CpuHasMwaitx();

EnginePumpRestMode ActiveEnginePumpRestMode();

uint64_t RestAfterEnginePump(EnginePumpRestMode mode);
inline uint64_t RestAfterEnginePump() {
  return RestAfterEnginePump(ActiveEnginePumpRestMode());
}

}

#endif
