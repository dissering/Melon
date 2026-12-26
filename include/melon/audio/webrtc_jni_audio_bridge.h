#ifndef MELON_AUDIO_WEBRTC_JNI_AUDIO_BRIDGE_H_
#define MELON_AUDIO_WEBRTC_JNI_AUDIO_BRIDGE_H_

#include "melon/status.h"

namespace jnivm {
class VM;
}

namespace melon::audio {

Status InstallWebRtcJniAudioBridge(jnivm::VM* vm);
Status ShutdownWebRtcJniAudioBridge(jnivm::VM* vm);

}

#endif
