#ifndef MELON_COMPAT_BIONIC_SIGNAL_RUNTIME_H_
#define MELON_COMPAT_BIONIC_SIGNAL_RUNTIME_H_

#include <signal.h>

#include <cstdint>

namespace melon::compat {

struct BionicSigaction {
  int flags = 0;
  int padding = 0;
  union {
    void (*handler)(int);
    void (*action)(int, siginfo_t*, void*);
  } callback{};
  std::uint64_t mask = 0;
  void (*restorer)() = nullptr;
};

static_assert(sizeof(BionicSigaction) == 32,
              "Android x86-64 sigaction ABI changed");

int BionicSigactionCall(int signal_number, const BionicSigaction* action,
                        BionicSigaction* old_action) noexcept;

}

extern "C" int melon_bionic_sigaction(
    int signal_number, const melon::compat::BionicSigaction* action,
    melon::compat::BionicSigaction* old_action);

#endif
