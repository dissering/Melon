#pragma once

#include <chrono>
#include <filesystem>
#include <string>

namespace melon {
namespace runtime {

std::string ReadRobloxAccountBlob(const std::filesystem::path& app_storage);

struct SavedAccountBlob {
  std::string blob;
  bool saved = false;
};

SavedAccountBlob WaitForSavedRobloxAccountBlob(
    const std::filesystem::path& app_storage,
    std::filesystem::file_time_type since, std::chrono::milliseconds timeout);

}
}
