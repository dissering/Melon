#ifndef MELON_RUNTIME_ROBLOX_CALL_PROTOCOL_BRIDGE_H_
#define MELON_RUNTIME_ROBLOX_CALL_PROTOCOL_BRIDGE_H_

#include "runtime/roblox_message_bus_request_bridge.h"

namespace melon {
namespace runtime {

std::unique_ptr<RobloxMessageBusRequestBridge> MakeRobloxCallProtocolBridge(
    JniEnvironmentProvider environment, RobloxMessageBusSymbols symbols,
    RobloxMessageBusObjects objects);

}
}
#endif
