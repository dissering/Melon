// Modified by vii. See README credits.
#ifndef MELON_PLATFORM_SDL_APPLICATION_METADATA_H_
#define MELON_PLATFORM_SDL_APPLICATION_METADATA_H_

#include "melon/platform/application_id.h"
#include "melon/status.h"

namespace melon {
namespace platform {

inline constexpr char kMelonApplicationName[] = "Melon";
inline constexpr const char* kMelonApplicationIdentifier = kApplicationId;

Status ConfigureSdlApplicationMetadata();

}
}

#endif
