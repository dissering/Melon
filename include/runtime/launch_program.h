#ifndef MELON_RUNTIME_LAUNCH_PROGRAM_H_
#define MELON_RUNTIME_LAUNCH_PROGRAM_H_

#include "runtime/environment.h"

namespace melon {
namespace runtime {

inline constexpr char kLaunchProgramVariable[] = "MELON_LAUNCH_PROGRAM";
bool StartLaunchProgram(const Environment& environment);

}
}

#endif
