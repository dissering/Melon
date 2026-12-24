#ifndef MELON_PLATFORM_ANDROID_LOG_OBSERVER_H_
#define MELON_PLATFORM_ANDROID_LOG_OBSERVER_H_

using MelonAndroidLogObserver = void (*)(int priority, const char* tag,
                                            const char* message);

extern "C" bool melon_android_log_add_observer(
    MelonAndroidLogObserver observer);
extern "C" void melon_android_log_remove_observer(
    MelonAndroidLogObserver observer);

#endif  // MELON_PLATFORM_ANDROID_LOG_OBSERVER_H_
