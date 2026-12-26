#ifndef MELON_RUNTIME_CA_BUNDLE_CLIENT_SETTINGS_H_
#define MELON_RUNTIME_CA_BUNDLE_CLIENT_SETTINGS_H_

#include <string>
#include <string_view>

namespace melon::runtime {

bool MergeCaBundleClientSettingsOverrides(std::string_view base_json,
                                          std::string* merged_json,
                                          std::string* error);

}

#endif
