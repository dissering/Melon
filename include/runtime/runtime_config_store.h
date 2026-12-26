#ifndef MELON_RUNTIME_RUNTIME_CONFIG_STORE_H_
#define MELON_RUNTIME_RUNTIME_CONFIG_STORE_H_

#include <cstddef>
#include <filesystem>
#include <functional>
#include <string>
#include <string_view>

namespace melon {
namespace runtime {

struct RuntimeConfigText {
  std::string text;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

struct RuntimeConfigSaveResult {
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

RuntimeConfigText ReadRuntimeConfigText(
    const std::filesystem::path& config_file);

RuntimeConfigSaveResult SaveRuntimeConfigText(
    const std::filesystem::path& config_file, std::string_view original,
    std::string_view text);

RuntimeConfigSaveResult SaveRuntimeConfigString(
    const std::filesystem::path& config_file, std::string_view key,
    std::string_view value);

inline constexpr std::size_t kNoReadLimit = static_cast<std::size_t>(-1);

RuntimeConfigText ReadOptionalTextFile(const std::filesystem::path& file,
                                       std::size_t limit = kNoReadLimit);

using TextFileCheck =
    std::function<std::string(const std::filesystem::path&)>;

RuntimeConfigSaveResult SaveCheckedTextFile(const std::filesystem::path& file,
                                            std::string_view original,
                                            std::string_view text,
                                            const TextFileCheck& check);

}
}

#endif
