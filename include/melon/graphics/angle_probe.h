#ifndef MELON_GRAPHICS_ANGLE_PROBE_H_
#define MELON_GRAPHICS_ANGLE_PROBE_H_

#include <string>

#include "melon/status.h"

namespace melon {
namespace graphics {

struct AngleProbeOptions {
  std::string egl_library_path;
  std::string gles_library_path;
};

Status InspectAngleLibraries(const AngleProbeOptions& options);

}
}

#endif
