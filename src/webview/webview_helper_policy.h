#ifndef MELON_WEBVIEW_WEBVIEW_HELPER_POLICY_H_
#define MELON_WEBVIEW_WEBVIEW_HELPER_POLICY_H_

#include <jsc/jsc.h>

#include <cstddef>
#include <optional>
#include <string>
#include <string_view>

namespace melon {
namespace webview {

inline constexpr std::size_t kMaximumHybridCommandBytes = 64 * 1024;
inline constexpr char kExecuteRobloxHandler[] = "executeRoblox";
inline constexpr char kRobloxWkHybridHandler[] = "RobloxWKHybrid";
inline constexpr char kCompatibilityHandler[] = "melonRobloxBridge";

enum class CaptchaEventType {
  kShown,
  kSuccess,
};

struct CaptchaEvent {
  CaptchaEventType type = CaptchaEventType::kShown;
  std::string callback_id;
};

struct UriPolicyResult {
  bool allowed = false;
  bool privileged_bridge_allowed = false;
  std::string scheme = "invalid";
  std::string host = "none";
};

bool ShouldDisableWebKitSandbox(std::string_view kernel_version,
                                const char* sandbox_override);
bool ShouldDisableWebViewHardwareAcceleration(const char* compositing_override);
bool ShouldForceSoftwareGtkRenderer(bool software_compositing,
                                    const char* renderer_override);
std::optional<std::string> GdkDisableWithoutGl(bool software_compositing,
                                               const char* current);

const char* AndroidBridgeSource();
std::string BuildRobloxAndroidUserAgent();
std::string UriPathForLog(const char* uri);
bool IsBrowserLoginUrl(std::string_view url);
bool IsAndroidStorePurchaseNavigation(const char* uri);
enum class StorePurchaseNavigation {
  kNone,
  kHandOff,
  kIgnore,
};
StorePurchaseNavigation ClassifyStorePurchaseNavigation(const char* current_uri,
                                                        const char* target_uri);
bool IsEssentialWebResource(const char* uri);
bool HttpErrorHidesPage(const char* uri);
std::string BoundedLogToken(const char* value, std::string_view fallback);
UriPolicyResult EvaluateNavigationUri(const char* uri);
const char* CaptchaEventName(CaptchaEventType type);
bool ExtractExecuteRobloxCommand(JSCValue* value, std::string* command);
bool ExtractRobloxWkHybridCommand(JSCValue* value, std::string* command);
bool ParseCaptchaEvent(std::string_view command, CaptchaEvent* event);
std::string BuildCallbackScript(std::string_view callback_id);

}
}

#endif
