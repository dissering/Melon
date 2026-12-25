// Copyright 2026 dissering
// SPDX-License-Identifier: GPL-3.0-or-later

// The frame-rate policy and Roblox settings XML writes live in the Rust
// frame-rate-policy crate (crates/frame-rate-policy); this file is the
// thin C++ wrapper behind the unchanged header API.
#include "runtime/frame_rate_policy.h"

#include <string>

extern "C" {
void melon_fps_parse(const char* value, int* out_mode, int* out_fps);
int melon_fps_cap(int mode, int fps);
int melon_fps_merge(const char* base_json, int mode, int fps,
                    char** out_json, char** err_out);
int melon_fps_write_quality(const char* root, int level, char** err_out);
int melon_fps_write_cap(const char* root, int fps, char** err_out);
int melon_fps_write_vr(const char* root, char** err_out);
char* melon_fps_describe_quality(const char* root);
void melon_fps_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

FrameRateLimitMode ModeFromInt(int mode) {
  switch (mode) {
    case 1:
      return FrameRateLimitMode::kDisplay;
    case 2:
      return FrameRateLimitMode::kFixed;
    case 3:
      return FrameRateLimitMode::kUnlimited;
    case 4:
      return FrameRateLimitMode::kInvalid;
    default:
      return FrameRateLimitMode::kUnmanaged;
  }
}

bool TakeError(char* error_message, std::string* error) {
  if (error_message == nullptr) return false;
  if (error != nullptr) *error = error_message;
  melon_fps_free_string(error_message);
  return true;
}

bool WriteWith(const std::filesystem::path& android_data_root,
               int (*write)(const char*, int, char**), int value,
               std::string* error) {
  char* error_message = nullptr;
  const std::string root = android_data_root.string();
  const int ok = write(root.c_str(), value, &error_message);
  if (ok != 0) return true;
  TakeError(error_message, error);
  return false;
}

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_fps_free_string(text);
  return result;
}

}  // namespace

FrameRatePolicy ParseFrameRatePolicy(std::string_view value) {
  const std::string text(value);
  int mode = 0;
  int fps = 0;
  melon_fps_parse(text.c_str(), &mode, &fps);
  return {ModeFromInt(mode), fps};
}

bool MergeFrameRateClientSettingsOverrides(const FrameRatePolicy& policy,
                                           std::string_view base_json,
                                           std::string* merged_json,
                                           std::string* error) {
  if (merged_json == nullptr) {
    if (error != nullptr) *error = "invalid frame-rate policy";
    return false;
  }
  const std::string base(base_json);
  char* out = nullptr;
  char* error_message = nullptr;
  const int ok = melon_fps_merge(base.c_str(), static_cast<int>(policy.mode),
                                 policy.fixed_fps, &out, &error_message);
  if (ok == 0) {
    melon_fps_free_string(out);
    if (!TakeError(error_message, error) && error != nullptr) {
      *error = "invalid frame-rate policy";
    }
    return false;
  }
  *merged_json = TakeString(out);
  return true;
}

std::optional<int> RobloxSettingsFramerateCap(const FrameRatePolicy& policy) {
  const int cap = melon_fps_cap(static_cast<int>(policy.mode), policy.fixed_fps);
  if (cap < 0) return std::nullopt;
  return cap;
}

bool WriteRobloxQualityLevel(const std::filesystem::path& android_data_root,
                             int level, std::string* error) {
  return WriteWith(android_data_root, melon_fps_write_quality, level, error);
}

bool WriteRobloxFramerateCap(const std::filesystem::path& android_data_root,
                             int fps, std::string* error) {
  return WriteWith(android_data_root, melon_fps_write_cap, fps, error);
}

bool WriteRobloxVrEnabled(const std::filesystem::path& android_data_root,
                          std::string* error) {
  char* error_message = nullptr;
  const std::string root = android_data_root.string();
  if (melon_fps_write_vr(root.c_str(), &error_message) != 0) return true;
  TakeError(error_message, error);
  return false;
}

std::string DescribeRobloxQualitySettings(
    const std::filesystem::path& android_data_root) {
  const std::string root = android_data_root.string();
  return TakeString(melon_fps_describe_quality(root.c_str()));
}

}  // namespace runtime
}  // namespace melon
