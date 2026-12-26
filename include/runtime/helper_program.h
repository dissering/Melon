#ifndef MELON_RUNTIME_HELPER_PROGRAM_H_
#define MELON_RUNTIME_HELPER_PROGRAM_H_

#include <filesystem>
#include <string_view>

#include "runtime/environment.h"

namespace melon {
namespace runtime {

std::filesystem::path FindHelperProgram(const Environment& environment,
                                        std::string_view override_variable,
                                        std::string_view name);

}
}

#endif
