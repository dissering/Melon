#ifndef MELON_COMPAT_ELF_BUILD_ID_H_
#define MELON_COMPAT_ELF_BUILD_ID_H_

#include <string>
#include <string_view>
#include <vector>

namespace melon::compat {

struct BuildIdResult {
  std::string build_id;
  std::string error;

  explicit operator bool() const noexcept { return error.empty(); }
};

BuildIdResult ReadElfBuildId(const std::string& path);

bool IsValidBuildId(std::string_view build_id) noexcept;

std::vector<std::string> ReadElfUndefinedImports(const std::string& path);

}

#endif
