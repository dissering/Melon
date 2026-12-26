#ifndef MELON_RUNTIME_RUNTIME_CONFIG_EDITOR_H_
#define MELON_RUNTIME_RUNTIME_CONFIG_EDITOR_H_

#include <string>
#include <string_view>

namespace melon {
namespace runtime {

struct RuntimeConfigEdit {
  std::string text;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

RuntimeConfigEdit SetRuntimeConfigString(std::string_view text,
                                         std::string_view key,
                                         std::string_view value);

RuntimeConfigEdit UnsetRuntimeConfigValue(std::string_view text,
                                          std::string_view key);

struct RuntimeConfigValue {
  bool found = false;
  std::string value;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

RuntimeConfigValue GetRuntimeConfigValue(std::string_view text,
                                         std::string_view key);

}
}

#endif
