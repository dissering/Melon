#ifndef MELON_COMPAT_BIONIC_RWLOCK_RUNTIME_H_
#define MELON_COMPAT_BIONIC_RWLOCK_RUNTIME_H_

#include <pthread.h>

extern "C" {

int melon_bionic_pthread_rwlock_init(pthread_rwlock_t* rwlock,
                                        const pthread_rwlockattr_t* attr);
int melon_bionic_pthread_rwlock_destroy(pthread_rwlock_t* rwlock);
int melon_bionic_pthread_rwlock_rdlock(pthread_rwlock_t* rwlock);
int melon_bionic_pthread_rwlock_wrlock(pthread_rwlock_t* rwlock);
int melon_bionic_pthread_rwlock_unlock(pthread_rwlock_t* rwlock);

}

#endif
