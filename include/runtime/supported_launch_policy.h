#ifndef MELON_RUNTIME_SUPPORTED_LAUNCH_POLICY_H_
#define MELON_RUNTIME_SUPPORTED_LAUNCH_POLICY_H_

#include <string>

namespace melon {
namespace runtime {

bool ApplySupportedLaunchPolicy(bool interactive, std::string* error = nullptr);

}
}

#endif
