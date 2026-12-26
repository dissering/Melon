#ifndef MELON_RUNTIME_HELPER_ENVIRONMENT_H_
#define MELON_RUNTIME_HELPER_ENVIRONMENT_H_

#include <cstring>
#include <vector>

namespace melon::runtime {

inline std::vector<char*> BuildHelperEnvironment(char* const* inherited) {
  constexpr char kOverrides[] = "MELON_CLIENT_SETTINGS_OVERRIDES_JSON=";
  std::vector<char*> result;
  for (char* const* entry = inherited; entry != nullptr && *entry != nullptr;
       ++entry) {
    if (std::strncmp(*entry, kOverrides, sizeof(kOverrides) - 1) != 0) {
      result.push_back(*entry);
    }
  }
  result.push_back(nullptr);
  return result;
}

}

#endif
