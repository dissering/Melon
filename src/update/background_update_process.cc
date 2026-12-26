// SPDX-License-Identifier: Apache-2.0

#include "update/background_update_process.h"

extern "C" {
int melon_um_background_mode(int parent);
}

namespace melon::update {

bool EnterBackgroundUpdateMode(pid_t parent) {
  return melon_um_background_mode(static_cast<int>(parent)) != 0;
}

}
