/*
 * Copyright (C) 2014 The Android Open Source Project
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

#ifndef __ANDROID_DLEXT_H__
#define __ANDROID_DLEXT_H__

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/cdefs.h>
#include <sys/types.h>



__BEGIN_DECLS

enum {
  ANDROID_DLEXT_RESERVED_ADDRESS      = 0x1,

  ANDROID_DLEXT_RESERVED_ADDRESS_HINT = 0x2,

  ANDROID_DLEXT_WRITE_RELRO           = 0x4,

  ANDROID_DLEXT_USE_RELRO             = 0x8,

  ANDROID_DLEXT_USE_LIBRARY_FD        = 0x10,

  ANDROID_DLEXT_USE_LIBRARY_FD_OFFSET    = 0x20,

  ANDROID_DLEXT_FORCE_LOAD = 0x40,


  ANDROID_DLEXT_USE_NAMESPACE = 0x200,

  ANDROID_DLEXT_RESERVED_ADDRESS_RECURSIVE = 0x400,

  ANDROID_DLEXT_MCPELAUNCHER_HOOKS = 0x800000,

  ANDROID_DLEXT_VALID_FLAG_BITS       = ANDROID_DLEXT_RESERVED_ADDRESS |
                                        ANDROID_DLEXT_RESERVED_ADDRESS_HINT |
                                        ANDROID_DLEXT_WRITE_RELRO |
                                        ANDROID_DLEXT_USE_RELRO |
                                        ANDROID_DLEXT_USE_LIBRARY_FD |
                                        ANDROID_DLEXT_USE_LIBRARY_FD_OFFSET |
                                        ANDROID_DLEXT_FORCE_LOAD |
                                        ANDROID_DLEXT_USE_NAMESPACE |
                                        ANDROID_DLEXT_RESERVED_ADDRESS_RECURSIVE |
                                        ANDROID_DLEXT_MCPELAUNCHER_HOOKS,
};

struct android_namespace_t;
struct mcpelauncher_hook_t {
  const char* name;
  void* value;
};

typedef struct android_dlextinfo {
  uint64_t flags;

  void*   reserved_addr;
  size_t  reserved_size;

  int     relro_fd;

  int     library_fd;
  off64_t library_fd_offset;

  struct android_namespace_t* library_namespace;

  struct mcpelauncher_hook_t* mcpelauncher_hooks;
} android_dlextinfo;

void* android_dlopen_ext(const char* __filename, int __flags, const android_dlextinfo* __info)
  __INTRODUCED_IN(21);

__END_DECLS


#endif
