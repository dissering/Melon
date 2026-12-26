/*
 * Copyright (C) 2015 The Android Open Source Project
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

#pragma once

#ifdef _WIN32
#include <sys/types.h>
#include <string>
#else
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace android {
namespace base {

#ifdef _WIN32
bool WideToUTF8(const wchar_t* utf16, const size_t size, std::string* utf8);

bool WideToUTF8(const wchar_t* utf16, std::string* utf8);

bool WideToUTF8(const std::wstring& utf16, std::string* utf8);

bool UTF8ToWide(const char* utf8, const size_t size, std::wstring* utf16);

bool UTF8ToWide(const char* utf8, std::wstring* utf16);

bool UTF8ToWide(const std::string& utf8, std::wstring* utf16);

bool UTF8PathToWindowsLongPath(const char* utf8, std::wstring* utf16);
#endif

namespace utf8 {

#ifdef _WIN32
FILE* fopen(const char* name, const char* mode);
int mkdir(const char* name, mode_t mode);
int open(const char* name, int flags, ...);
int unlink(const char* name);
#else
using ::fopen;
using ::mkdir;
using ::open;
using ::unlink;
#endif

}
}
}
