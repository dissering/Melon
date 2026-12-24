#ifndef MELON_AUDIO_OPENSL_PLAYBACK_RUNTIME_H_
#define MELON_AUDIO_OPENSL_PLAYBACK_RUNTIME_H_

#include <cstdint>

#include "melon/audio/opensl_runtime_abi.h"

#if defined(__GNUC__) || defined(__clang__)
#define MELON_OPENSL_EXPORT __attribute__((visibility("default")))
#else
#define MELON_OPENSL_EXPORT
#endif

// Process-wide, content-free evidence from the production OpenSL boundary.
// Counters contain no audio samples, filenames, account data, or device names.
struct MelonOpenSlRuntimeStats {
  std::uint64_t submitted_buffers;
  std::uint64_t consumed_buffers;
  std::uint64_t clean_player_shutdowns;
};

extern "C" {

#if !defined(MELON_USE_SYSTEM_OPENSL_HEADERS)
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_ANDROIDCONFIGURATION;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_ANDROIDSIMPLEBUFFERQUEUE;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_BUFFERQUEUE;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_ENGINE;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_PLAY;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_RECORD;
extern MELON_OPENSL_EXPORT const
    melon::audio::opensl_abi::InterfaceId SL_IID_VOLUME;

MELON_OPENSL_EXPORT melon::audio::opensl_abi::Result
MELON_OPENSL_API_ENTRY slCreateEngine(
    melon::audio::opensl_abi::Object* engine,
    melon::audio::opensl_abi::Uint32 num_options,
    const melon::audio::opensl_abi::EngineOption* options,
    melon::audio::opensl_abi::Uint32 num_interfaces,
    const melon::audio::opensl_abi::InterfaceId* interface_ids,
    const melon::audio::opensl_abi::Boolean* interface_required);
#endif

MELON_OPENSL_EXPORT melon::audio::opensl_abi::Result
melonOpenSlGetRuntimeStats(MelonOpenSlRuntimeStats* stats,
                              std::uint32_t stats_size);

}  // extern "C"

#endif  // MELON_AUDIO_OPENSL_PLAYBACK_RUNTIME_H_
