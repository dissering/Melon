// SPDX-License-Identifier: Apache-2.0

#include "runtime/http_client_policy.h"

#include <string>

extern "C" {
int melon_cs_merge_http(const char* base_json, char** out_json,
                        char** err_out);
void melon_cs_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

bool MergeWith(const std::string& base, std::string* merged_json,
               std::string* error) {
  char* out = nullptr;
  char* error_message = nullptr;
  if (melon_cs_merge_http(base.c_str(), &out, &error_message) == 0) {
    melon_cs_free_string(out);
    if (error_message != nullptr) {
      if (error != nullptr) *error = error_message;
      melon_cs_free_string(error_message);
    }
    return false;
  }
  if (merged_json != nullptr) *merged_json = out != nullptr ? out : "";
  melon_cs_free_string(out);
  return true;
}

}

bool MergeHttpClientSettingsOverrides(std::string_view base_json,
                                      std::string* merged_json,
                                      std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) {
      *error = "HttpClient settings output is required";
    }
    return false;
  }
  return MergeWith(std::string(base_json), merged_json, error);
}

}
}
