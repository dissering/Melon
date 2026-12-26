#include "runtime/roblox_call_protocol_bridge.h"

namespace melon {
namespace runtime {

std::unique_ptr<RobloxMessageBusRequestBridge> MakeRobloxCallProtocolBridge(
    JniEnvironmentProvider environment, RobloxMessageBusSymbols symbols,
    RobloxMessageBusObjects objects) {
  return std::make_unique<RobloxMessageBusRequestBridge>(
      environment, symbols, objects, "Call",
      std::vector<std::string>{"getCallState"},
      [](JNIEnv* env, jstring request, std::size_t) {
        if (request && env->GetStringUTFLength(request) > 65536) {
          return RobloxMessageBusReply{"{}", 13, "oversized_request"};
        }
        return RobloxMessageBusReply{
            R"({"status":"Idle","muted":true,"camEnabled":false})", 0, "idle"};
      });
}

}
}
