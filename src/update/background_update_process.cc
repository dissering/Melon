// SPDX-License-Identifier: Apache-2.0

// Background-update mode (nice + parent-death signal) lives in the Rust
// update-misc crate (crates/update-misc); this file is the thin C++
// wrapper behind the unchanged header API.
#include "update/background_update_process.h"

extern "C" {
int melon_um_background_mode(int parent);
}

namespace melon::update {

bool EnterBackgroundUpdateMode(pid_t parent) {
  return melon_um_background_mode(static_cast<int>(parent)) != 0;
}

}  // namespace melon::update
