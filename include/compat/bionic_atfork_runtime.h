#ifndef MELON_COMPAT_BIONIC_ATFORK_RUNTIME_H_
#define MELON_COMPAT_BIONIC_ATFORK_RUNTIME_H_

namespace melon::compat {

using BionicAtForkCallback = void (*)(void);

// POSIX cannot unregister by dso_handle, so registered guest callbacks must
// remain mapped for every later fork.
int RegisterBionicAtFork(BionicAtForkCallback prepare,
                         BionicAtForkCallback parent,
                         BionicAtForkCallback child, void* dso_handle) noexcept;

}  // namespace melon::compat

extern "C" {

int melon_bionic_register_atfork(
    melon::compat::BionicAtForkCallback prepare,
    melon::compat::BionicAtForkCallback parent,
    melon::compat::BionicAtForkCallback child, void* dso_handle);

}  // extern "C"

#endif  // MELON_COMPAT_BIONIC_ATFORK_RUNTIME_H_
