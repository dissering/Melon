// SPDX-License-Identifier: Apache-2.0

#include "runtime/crash_report_policy.h"

#include <string>

extern "C" {
int melon_cs_merge_crash(const char* base_json, char** out_json,
                         char** err_out);
int melon_cs_merge_crash_fast(const char* base_json, char** out_json,
                              char** err_out);
void melon_cs_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

bool MergeWith(int (*merge)(const char*, char**, char**),
               std::string_view base_json, std::string* merged_json,
               std::string* error) {
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  if (merge(base.c_str(), &out, &error_message) == 0) {
    melon_cs_free_string(out);
    if (error_message != nullptr) {
      if (error != nullptr) *error = error_message;
      melon_cs_free_string(error_message);
    }
    return false;
  }
  *merged_json = out != nullptr ? out : "";
  melon_cs_free_string(out);
  return true;
}

}

bool MergeCrashReportClientSettingsOverrides(std::string_view base_json,
                                             std::string* merged_json,
                                             std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "crash-report client-settings output is required";
    }
    return false;
  }
  return MergeWith(melon_cs_merge_crash, base_json, merged_json, error);
}

bool MergeCrashReportFastFlagsOverrides(std::string_view base_json,
                                        std::string* merged_json,
                                        std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "crash-report fast-flags output is required";
    }
    return false;
  }
  return MergeWith(melon_cs_merge_crash_fast, base_json, merged_json, error);
}

}
}
