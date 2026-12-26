#ifndef MELON_COMPAT_BIONIC_PTHREAD_CREATE_RUNTIME_H_
#define MELON_COMPAT_BIONIC_PTHREAD_CREATE_RUNTIME_H_

#include <pthread.h>
#include <sched.h>
#include <sys/types.h>

#include <cstddef>

namespace melon::compat {

using NativeThreadInitializer = void (*)();

inline constexpr size_t kBionicLp64DefaultThreadStackSize =
    (1U * 1024U * 1024U) - (32U * 1024U);
static_assert(kBionicLp64DefaultThreadStackSize == 1015808U);

inline constexpr size_t kBionicLp64FallbackThreadStackSize = 2U * 1024U * 1024U;

void ConfigureBionicPthreadThreadInitializer(
    NativeThreadInitializer initializer) noexcept;

}

struct MelonBionicPthreadAttr;

extern "C" int melon_bionic_pthread_create(
    pthread_t* thread, const MelonBionicPthreadAttr* attr,
    void* (*start_routine)(void*), void* argument);

extern "C" int melon_bionic_pthread_setschedparam(
    pthread_t thread, int policy, const struct sched_param* parameters);
extern "C" int melon_bionic_sched_setscheduler(
    pid_t tid, int policy, const struct sched_param* parameters);

#endif
