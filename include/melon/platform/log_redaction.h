#ifndef MELON_PLATFORM_LOG_REDACTION_H_
#define MELON_PLATFORM_LOG_REDACTION_H_

#include <string>
#include <string_view>

namespace melon::platform {

std::string RedactJoinTickets(std::string_view text);

}

#endif
