/*
 * Copyright (C) 2007 The Android Open Source Project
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


#ifndef __HASHMAP_H
#define __HASHMAP_H

#include <stdbool.h>
#include <stdlib.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct Hashmap Hashmap;

Hashmap* hashmapCreate(size_t initialCapacity,
        int (*hash)(void* key), bool (*equals)(void* keyA, void* keyB));

void hashmapFree(Hashmap* map);

int hashmapHash(void* key, size_t keySize);

void* hashmapPut(Hashmap* map, void* key, void* value);

void* hashmapGet(Hashmap* map, void* key);

void* hashmapRemove(Hashmap* map, void* key);

void hashmapForEach(Hashmap* map, bool (*callback)(void* key, void* value, void* context),
                    void* context);


void hashmapLock(Hashmap* map);

void hashmapUnlock(Hashmap* map);

#ifdef __cplusplus
}
#endif

#endif
