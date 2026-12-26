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

#include "entry_name_utils-inl.h"

#include <gtest/gtest.h>

TEST(entry_name_utils, NullChars) {
  const uint8_t zeroes[] = {0x41, 0x52, 0x00, 0x53, 0x45};
  ASSERT_FALSE(IsValidEntryName(zeroes, sizeof(zeroes)));

  const uint8_t zeroes_continuation_chars[] = {0xc2, 0xa1, 0xc2, 0x00};
  ASSERT_FALSE(IsValidEntryName(zeroes_continuation_chars, sizeof(zeroes_continuation_chars)));
}

TEST(entry_name_utils, InvalidSequence) {
  const uint8_t invalid[] = {0x41, 0xfe};
  ASSERT_FALSE(IsValidEntryName(invalid, sizeof(invalid)));

  const uint8_t invalid2[] = {0x41, 0x91};
  ASSERT_FALSE(IsValidEntryName(invalid2, sizeof(invalid2)));
}

TEST(entry_name_utils, TruncatedContinuation) {
  const uint8_t truncated[] = {0xe0, 0xb4, 0x85, 0xe0, 0xb4};
  ASSERT_FALSE(IsValidEntryName(truncated, sizeof(truncated)));

  const uint8_t truncated2[] = {0xc2, 0xc2, 0xa1};
  ASSERT_FALSE(IsValidEntryName(truncated2, sizeof(truncated2)));
}

TEST(entry_name_utils, BadContinuation) {
  const uint8_t bad[] = {0xc2, 0xa1, 0xc2, 0x41};
  ASSERT_FALSE(IsValidEntryName(bad, sizeof(bad)));

  const uint8_t bad2[] = {0xc2, 0xa1, 0xc2, 0xfe};
  ASSERT_FALSE(IsValidEntryName(bad2, sizeof(bad2)));
}
