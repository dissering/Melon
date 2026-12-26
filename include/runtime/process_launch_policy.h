#ifndef MELON_RUNTIME_PROCESS_LAUNCH_POLICY_H_
#define MELON_RUNTIME_PROCESS_LAUNCH_POLICY_H_

#include <string>
#include <vector>

namespace melon::runtime {

std::vector<std::string> ClearHostMimallocEnvironment(std::string* error);

std::string ApplyInteractiveProcessLaunchPolicy();

}

#endif
