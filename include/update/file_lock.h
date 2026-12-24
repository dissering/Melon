#ifndef MELON_UPDATE_FILE_LOCK_H_
#define MELON_UPDATE_FILE_LOCK_H_

#include <chrono>
#include <string>
#include <string_view>

namespace melon::update {

bool LockExclusiveWithin(int descriptor, std::chrono::milliseconds wait,
                         std::string_view what, std::string* error);

}

#endif
