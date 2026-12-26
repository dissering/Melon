#ifndef MELON_AUDIO_FMOD_JNI_AUDIO_BRIDGE_H_
#define MELON_AUDIO_FMOD_JNI_AUDIO_BRIDGE_H_

#include "melon/status.h"

namespace jnivm {
class VM;
}

namespace melon::audio {

Status InstallFmodJniAudioBridge(jnivm::VM* vm);

Status ShutdownFmodJniAudioBridge(jnivm::VM* vm);

}

#endif
