#ifndef MELON_RUNTIME_CRASH_REPORT_POLICY_H_
#define MELON_RUNTIME_CRASH_REPORT_POLICY_H_

#include <string>
#include <string_view>

namespace melon {
namespace runtime {

bool MergeCrashReportClientSettingsOverrides(std::string_view base_json,
                                             std::string* merged_json,
                                             std::string* error);

bool MergeCrashReportFastFlagsOverrides(std::string_view base_json,
                                        std::string* merged_json,
                                        std::string* error);

}
}

#endif
