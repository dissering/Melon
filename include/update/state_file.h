#ifndef MELON_UPDATE_STATE_FILE_H_
#define MELON_UPDATE_STATE_FILE_H_

#include <filesystem>
#include <nlohmann/json.hpp>

namespace melon::update {

nlohmann::json ReadStateFile(const std::filesystem::path& path);
bool WriteStateFile(const std::filesystem::path& path,
                    const nlohmann::json& document);

}

#endif
