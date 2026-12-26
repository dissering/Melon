#ifndef MELON_COMPAT_BIONIC_ATFORK_RUNTIME_H_
#define MELON_COMPAT_BIONIC_ATFORK_RUNTIME_H_

namespace melon::compat {

using BionicAtForkCallback = void (*)(void);

int RegisterBionicAtFork(BionicAtForkCallback prepare,
                         BionicAtForkCallback parent,
                         BionicAtForkCallback child, void* dso_handle) noexcept;

}

extern "C" {

int melon_bionic_register_atfork(
    melon::compat::BionicAtForkCallback prepare,
    melon::compat::BionicAtForkCallback parent,
    melon::compat::BionicAtForkCallback child, void* dso_handle);

}

#endif
