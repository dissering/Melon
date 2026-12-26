#ifndef MELON_RUNTIME_COMMAND_LINE_H_
#define MELON_RUNTIME_COMMAND_LINE_H_

#include <functional>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "melon/status.h"

namespace melon {
namespace runtime {

enum class CommandMode {
  kRun,
  kHelp,
  kVersion,
  kSettings,
};

enum class WindowMode {
  kUnspecified,
  kHeadless,
  kWindowed,
};

struct CommandLineOptions {
  CommandMode mode = CommandMode::kRun;
  WindowMode window_mode = WindowMode::kUnspecified;
  std::optional<bool> vr_enabled;
  std::string program_name = "melon";
  std::string roblox_library_path;
  std::string graphics_backend;
  std::string raw_launch_argument;
  std::string launch_request_json;
  int launch_argument_index = -1;
  bool allow_unverified_build = false;
  bool force_run_latest = false;
  bool play = false;
  std::string profile_trace_path;
};

struct CommandLineParseResult {
  CommandLineOptions options;
  std::string error;
  bool launch_link_rejected = false;

  explicit operator bool() const { return error.empty(); }
};

using ShareLinkResolver =
    std::function<Status(std::string_view code, std::string* link)>;

CommandLineParseResult ParseCommandLine(int argc, const char* const argv[]);
CommandLineParseResult ParseCommandLine(
    int argc, const char* const argv[],
    const ShareLinkResolver& resolve_share_link);
void ScrubCommandLineLaunchArguments(CommandLineOptions* options, int argc,
                                     char* argv[]);
bool ApplyCommandLineEnvironment(const CommandLineOptions& options,
                                 std::string* error);
std::string CommandLineUsage(const std::string& program_name);

}
}

#endif
