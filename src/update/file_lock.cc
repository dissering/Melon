// SPDX-License-Identifier: Apache-2.0

// The timed exclusive lock lives in the Rust update-state crate
// (crates/update-state); this file is the thin C++ wrapper behind the
// unchanged header API.
#include "update/file_lock.h"

#include <string>

extern "C" {
int melon_update_lock_within(int descriptor, long long wait_ms,
                             const char* what, char** err_out);
void melon_state_free_string(char* text);
}

namespace melon::update {

bool LockExclusiveWithin(int descriptor, std::chrono::milliseconds wait,
                         std::string_view what, std::string* error) {
  const std::string label(what);
  char* error_message = nullptr;
  const long long wait_ms = static_cast<long long>(wait.count());
  if (melon_update_lock_within(descriptor, wait_ms, label.c_str(),
                               error != nullptr ? &error_message : nullptr) !=
      0) {
    return true;
  }
  if (error_message != nullptr) {
    if (error != nullptr) *error = error_message;
    melon_state_free_string(error_message);
  }
  return false;
}

}  // namespace melon::update
