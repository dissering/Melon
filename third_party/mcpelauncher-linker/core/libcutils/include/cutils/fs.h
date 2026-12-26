/*
 * Copyright (C) 2012 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

#ifndef __CUTILS_FS_H
#define __CUTILS_FS_H

#include <sys/types.h>
#include <unistd.h>

#ifndef TEMP_FAILURE_RETRY
#define TEMP_FAILURE_RETRY(exp) ({         \
    typeof (exp) _rc;                      \
    do {                                   \
        _rc = (exp);                       \
    } while (_rc == -1 && errno == EINTR); \
    _rc; })
#endif

#ifdef __cplusplus
extern "C" {
#endif

extern int fs_prepare_dir(const char* path, mode_t mode, uid_t uid, gid_t gid);

extern int fs_prepare_dir_strict(const char* path, mode_t mode, uid_t uid, gid_t gid);

extern int fs_prepare_file_strict(const char* path, mode_t mode, uid_t uid, gid_t gid);


extern int fs_read_atomic_int(const char* path, int* value);

extern int fs_write_atomic_int(const char* path, int value);

extern int fs_mkdirs(const char* path, mode_t mode);

#ifdef __cplusplus
}
#endif

#endif
