#ifndef MELON_WEBVIEW_ROBLOX_CHALLENGE_FEATURES_H_
#define MELON_WEBVIEW_ROBLOX_CHALLENGE_FEATURES_H_

#include <string_view>

namespace melon::webview {

inline bool IsRobloxChallengeSolvedFeature(std::string_view feature) {
  return feature == "CaptchaSuccess" || feature == "challengeCompleted" ||
         feature == "ChallengeCompleted";
}

}

#endif
