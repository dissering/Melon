/*
 * Copyright (C) 2019 The Android Open Source Project
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 *  * Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 *  * Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in
 *    the documentation and/or other materials provided with the
 *    distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 * "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 * LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
 * FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
 * COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,
 * INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING,
 * BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS
 * OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED
 * AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
 * OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT
 * OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

#pragma once


#include <sys/cdefs.h>

#include <pthread.h>
#include <time.h>

#define ONCE_FLAG_INIT PTHREAD_ONCE_INIT
#define TSS_DTOR_ITERATIONS PTHREAD_DESTRUCTOR_ITERATIONS

typedef pthread_cond_t cnd_t;
typedef pthread_t thrd_t;
typedef pthread_key_t tss_t;
typedef pthread_mutex_t mtx_t;

typedef void (*tss_dtor_t)(void*);
typedef int (*thrd_start_t)(void*);

typedef pthread_once_t once_flag;

enum {
  mtx_plain = 0x1,
  mtx_recursive = 0x2,
  mtx_timed = 0x4,
};

enum {
  thrd_success = 0,
  thrd_busy = 1,
  thrd_error = 2,
  thrd_nomem = 3,
  thrd_timedout = 4,
};

#if !defined(__cplusplus)
#define thread_local _Thread_local
#endif

__BEGIN_DECLS

#if __ANDROID_API__ >= 30

void call_once(once_flag* __flag, void (*__function)(void)) __INTRODUCED_IN(30);



int cnd_broadcast(cnd_t* __cond) __INTRODUCED_IN(30);

void cnd_destroy(cnd_t* __cond) __INTRODUCED_IN(30);

int cnd_init(cnd_t* __cond) __INTRODUCED_IN(30);

int cnd_signal(cnd_t* __cond) __INTRODUCED_IN(30);

int cnd_timedwait(cnd_t* __cond, mtx_t* __mutex, const struct timespec* __timeout)
    __INTRODUCED_IN(30);

int cnd_wait(cnd_t* __cond, mtx_t* __mutex) __INTRODUCED_IN(30);



void mtx_destroy(mtx_t* __mutex) __INTRODUCED_IN(30);

int mtx_init(mtx_t* __mutex, int __type) __INTRODUCED_IN(30);

int mtx_lock(mtx_t* __mutex) __INTRODUCED_IN(30);

int mtx_timedlock(mtx_t* __mutex, const struct timespec* __timeout) __INTRODUCED_IN(30);

int mtx_trylock(mtx_t* __mutex) __INTRODUCED_IN(30);

int mtx_unlock(mtx_t* __mutex) __INTRODUCED_IN(30);



int thrd_create(thrd_t* __thrd, thrd_start_t __function, void* __arg) __INTRODUCED_IN(30);

thrd_t thrd_current(void) __INTRODUCED_IN(30);

int thrd_detach(thrd_t __thrd) __INTRODUCED_IN(30);

int thrd_equal(thrd_t __lhs, thrd_t __rhs) __INTRODUCED_IN(30);

void thrd_exit(int __result) __noreturn __INTRODUCED_IN(30);

int thrd_join(thrd_t __thrd, int* __result) __INTRODUCED_IN(30);

int thrd_sleep(const struct timespec* __duration, struct timespec* __remaining) __INTRODUCED_IN(30);

void thrd_yield(void) __INTRODUCED_IN(30);



int tss_create(tss_t* __key, tss_dtor_t __dtor) __INTRODUCED_IN(30);

void tss_delete(tss_t __key) __INTRODUCED_IN(30);

void* tss_get(tss_t __key) __INTRODUCED_IN(30);

int tss_set(tss_t __key, void* __value) __INTRODUCED_IN(30);

#endif

__END_DECLS

#include <android/legacy_threads_inlines.h>
