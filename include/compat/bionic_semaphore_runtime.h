#ifndef MELON_COMPAT_BIONIC_SEMAPHORE_RUNTIME_H_
#define MELON_COMPAT_BIONIC_SEMAPHORE_RUNTIME_H_

#include <semaphore.h>

extern "C" {

int melon_bionic_sem_init(sem_t* semaphore, int process_shared,
                             unsigned int value);
int melon_bionic_sem_destroy(sem_t* semaphore);
int melon_bionic_sem_wait(sem_t* semaphore);
int melon_bionic_sem_post(sem_t* semaphore);

}

#endif
