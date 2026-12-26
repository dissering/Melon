#ifndef MELON_PLATFORM_SDL_EVENT_CONVERTER_H_
#define MELON_PLATFORM_SDL_EVENT_CONVERTER_H_

#include <SDL3/SDL_events.h>
#include <SDL3/SDL_video.h>

#include "melon/platform/platform_runtime.h"

namespace melon {
namespace platform {

bool ConvertSdlEvent(SDL_Window* window, const SDL_Event& source,
                     PlatformEvent* destination);

}
}

#endif
