#ifndef MELON_WINDOW_WAYLAND_COMMIT_WAIT_H_
#define MELON_WINDOW_WAYLAND_COMMIT_WAIT_H_

#include <chrono>

struct SDL_Window;

namespace melon {
namespace window {

bool MelonRunsOnNiri();

void MelonWaitForSurfaceCommits(SDL_Window* window,
                                   std::chrono::milliseconds timeout);

}
}

#endif
