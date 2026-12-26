#ifndef MELON_RUNTIME_RUNNING_INSTANCE_H_
#define MELON_RUNTIME_RUNNING_INSTANCE_H_

#include <sys/types.h>

#include <chrono>
#include <filesystem>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "runtime/environment.h"

namespace melon {
namespace runtime {

inline constexpr char kInstanceLockVariable[] = "MELON_INSTANCE_LOCK";
inline constexpr char kRestartProgramVariable[] = "MELON_RESTART_PROGRAM";

bool CanRestartFromSettings(const Environment& environment);

std::optional<pid_t> FindFlockHolder(std::string_view proc_locks,
                                     dev_t device, ino_t inode);

struct RunningInstance {
  bool running = false;
  pid_t pid = 0;
};

RunningInstance FindRunningInstance(const std::filesystem::path& lock_file);

bool StopRunningInstance(const std::filesystem::path& lock_file,
                         std::chrono::milliseconds timeout,
                         std::string* error);

struct LaunchCommand {
  std::vector<std::string> arguments;
  std::vector<std::string> environment;
  std::filesystem::path working_directory;
};

std::vector<std::string> ParseProcArguments(std::string_view cmdline);
std::vector<std::string> ParseProcEnvironment(std::string_view variables);

std::optional<LaunchCommand> ReadLaunchCommand(pid_t pid);

bool StartDetached(const std::filesystem::path& program, std::string* error,
                   const LaunchCommand& command = {});

bool RestartRunningInstance(const std::filesystem::path& lock_file,
                            const std::filesystem::path& program,
                            std::chrono::milliseconds timeout,
                            std::string* error);

bool ReplaceProcess(const std::filesystem::path& program,
                    const LaunchCommand& command, std::string* error);

}
}

#endif
