#ifndef MELON_WINDOW_WAYLAND_COMMIT_WAIT_H_
#define MELON_WINDOW_WAYLAND_COMMIT_WAIT_H_

#include <chrono>

struct SDL_Window;

namespace melon {
namespace window {

bool MelonRunsOnNiri();

// Without wp_pointer_warp_v1, SDL warps with a hint on a lock it destroys at
// once. niri holds commits until their frame's GPU work ends, so a hint queued
// behind a slow frame is lost. Call this first, with host presents held off.
void MelonWaitForSurfaceCommits(SDL_Window* window,
                                   std::chrono::milliseconds timeout);

}  // namespace window
}  // namespace melon

#endif
