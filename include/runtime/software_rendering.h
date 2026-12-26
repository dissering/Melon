#ifndef MELON_RUNTIME_SOFTWARE_RENDERING_H_
#define MELON_RUNTIME_SOFTWARE_RENDERING_H_

#include <string>

namespace melon {

struct SoftwareRendering {
  bool applied = false;
  std::string user_gdk_disable;
};

SoftwareRendering UseSoftwareRendering();

}

#endif
