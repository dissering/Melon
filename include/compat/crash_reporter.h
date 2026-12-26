#ifndef MELON_COMPAT_CRASH_REPORTER_H_
#define MELON_COMPAT_CRASH_REPORTER_H_

#include <signal.h>

namespace melon::compat {

bool InstallCrashReporter();

bool CrashReporterOwns(int signal_number);

bool IgnoreBrokenPipes();

void InstallThreadCrashStack();

int SetGuestCrashAction(int signal_number, const struct sigaction* action,
                        struct sigaction* old_action);

}

#endif
