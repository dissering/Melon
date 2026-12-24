#ifndef MELON_PLUGINS_HELPER_SDK_SOURCE_H_
#define MELON_PLUGINS_HELPER_SDK_SOURCE_H_

namespace melon::plugins::helper {

// melon:internal sets up console, timers and the call and event plumbing.
// melon:plugin is the module plugins import.
extern const char kInternalModule[];
extern const char kPluginModule[];

}

#endif
