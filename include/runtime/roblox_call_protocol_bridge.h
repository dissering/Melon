#ifndef MELON_RUNTIME_ROBLOX_CALL_PROTOCOL_BRIDGE_H_
#define MELON_RUNTIME_ROBLOX_CALL_PROTOCOL_BRIDGE_H_

#include "runtime/roblox_message_bus_request_bridge.h"

namespace melon {
namespace runtime {

// In-experience CoreScripts query the app's cross-experience call state before
// initializing voice. Melon does not start or accept cross-experience calls,
// so that state is Idle. This query neither joins voice nor opens a microphone.
std::unique_ptr<RobloxMessageBusRequestBridge> MakeRobloxCallProtocolBridge(
    JniEnvironmentProvider environment, RobloxMessageBusSymbols symbols,
    RobloxMessageBusObjects objects);

}  // namespace runtime
}  // namespace melon
#endif
