#ifndef MELON_UPDATE_BACKGROUND_UPDATE_PROCESS_H_
#define MELON_UPDATE_BACKGROUND_UPDATE_PROCESS_H_

#include <sys/types.h>

namespace melon::update {

// For the download-only updater that runs while Roblox plays: drops to the
// lowest CPU priority (and so the lowest disk priority), and when `parent` is
// set, ends with SIGTERM once that process exits. False when `parent` is
// already gone.
bool EnterBackgroundUpdateMode(pid_t parent);

}  // namespace melon::update

#endif  // MELON_UPDATE_BACKGROUND_UPDATE_PROCESS_H_
