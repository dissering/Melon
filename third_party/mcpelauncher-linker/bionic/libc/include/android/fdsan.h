/*
 * Copyright (C) 2018 The Android Open Source Project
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

#include <stdbool.h>
#include <stdint.h>
#include <sys/cdefs.h>

__BEGIN_DECLS


enum android_fdsan_owner_type {
  ANDROID_FDSAN_OWNER_TYPE_GENERIC_00 = 0,
  ANDROID_FDSAN_OWNER_TYPE_GENERIC_FF = 255,

  ANDROID_FDSAN_OWNER_TYPE_FILE = 1,

  ANDROID_FDSAN_OWNER_TYPE_DIR = 2,

  ANDROID_FDSAN_OWNER_TYPE_UNIQUE_FD = 3,

  ANDROID_FDSAN_OWNER_TYPE_SQLITE = 4,

  ANDROID_FDSAN_OWNER_TYPE_FILEINPUTSTREAM = 5,

  ANDROID_FDSAN_OWNER_TYPE_FILEOUTPUTSTREAM = 6,

  ANDROID_FDSAN_OWNER_TYPE_RANDOMACCESSFILE = 7,

  ANDROID_FDSAN_OWNER_TYPE_PARCELFILEDESCRIPTOR = 8,

  ANDROID_FDSAN_OWNER_TYPE_ART_FDFILE = 9,

  ANDROID_FDSAN_OWNER_TYPE_DATAGRAMSOCKETIMPL = 10,

  ANDROID_FDSAN_OWNER_TYPE_SOCKETIMPL = 11,

  ANDROID_FDSAN_OWNER_TYPE_ZIPARCHIVE = 12,
};

uint64_t android_fdsan_create_owner_tag(enum android_fdsan_owner_type type, uint64_t tag) __INTRODUCED_IN(29) __attribute__((__weak__));

void android_fdsan_exchange_owner_tag(int fd, uint64_t expected_tag, uint64_t new_tag) __INTRODUCED_IN(29) __attribute__((__weak__));

int android_fdsan_close_with_tag(int fd, uint64_t tag) __INTRODUCED_IN(29) __attribute__((__weak__));

uint64_t android_fdsan_get_owner_tag(int fd) __INTRODUCED_IN(29);

const char* android_fdsan_get_tag_type(uint64_t tag) __INTRODUCED_IN(29);

uint64_t android_fdsan_get_tag_value(uint64_t tag) __INTRODUCED_IN(29);

enum android_fdsan_error_level {
  ANDROID_FDSAN_ERROR_LEVEL_DISABLED,

  ANDROID_FDSAN_ERROR_LEVEL_WARN_ONCE,

  ANDROID_FDSAN_ERROR_LEVEL_WARN_ALWAYS,

  ANDROID_FDSAN_ERROR_LEVEL_FATAL,
};

enum android_fdsan_error_level android_fdsan_get_error_level() __INTRODUCED_IN(29) __attribute__((__weak__));

enum android_fdsan_error_level android_fdsan_set_error_level(enum android_fdsan_error_level new_level) __INTRODUCED_IN(29) __attribute__((__weak__));

enum android_fdsan_error_level android_fdsan_set_error_level_from_property(enum android_fdsan_error_level default_level) __INTRODUCED_IN(30) __attribute__((__weak__));
__END_DECLS
