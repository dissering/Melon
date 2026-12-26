#ifndef MELON_PLATFORM_SDL_WINDOW_ICON_H_
#define MELON_PLATFORM_SDL_WINDOW_ICON_H_

#include "melon/status.h"

struct SDL_Window;

namespace melon {
namespace platform {

Status ApplySdlWindowIcon(SDL_Window* window);

}
}

#endif
