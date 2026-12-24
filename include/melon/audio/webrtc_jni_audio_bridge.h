#ifndef MELON_AUDIO_WEBRTC_JNI_AUDIO_BRIDGE_H_
#define MELON_AUDIO_WEBRTC_JNI_AUDIO_BRIDGE_H_

#include "melon/status.h"

namespace jnivm {
class VM;
}

namespace melon::audio {

// Installs WebRtcAudioManager, WebRtcAudioRecord and WebRtcAudioTrack. The
// manager only advertises the host PCM contract; capture opens on recording
// init, never on manager construction. SDL's audio subsystem must remain alive
// until ShutdownWebRtcJniAudioBridge.
Status InstallWebRtcJniAudioBridge(jnivm::VM* vm);
Status ShutdownWebRtcJniAudioBridge(jnivm::VM* vm);

}  // namespace melon::audio

#endif  // MELON_AUDIO_WEBRTC_JNI_AUDIO_BRIDGE_H_
