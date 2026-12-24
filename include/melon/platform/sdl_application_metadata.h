// Modified by vii from komaruworld/mocktail. See README "About this fork".
#ifndef MELON_PLATFORM_SDL_APPLICATION_METADATA_H_
#define MELON_PLATFORM_SDL_APPLICATION_METADATA_H_

#include "melon/platform/application_id.h"
#include "melon/status.h"

namespace melon {
namespace platform {

inline constexpr char kMelonApplicationName[] = "Melon";
inline constexpr const char* kMelonApplicationIdentifier = kApplicationId;

// Configures the stable compositor identity before SDL initializes. The
// identifier matches the installed desktop file and icon name so Wayland and
// X11 compositors can group the runtime window with its launcher.
Status ConfigureSdlApplicationMetadata();

}  // namespace platform
}  // namespace melon

#endif  // MELON_PLATFORM_SDL_APPLICATION_METADATA_H_
