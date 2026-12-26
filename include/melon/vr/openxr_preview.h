#ifndef MELON_VR_OPENXR_PREVIEW_H_
#define MELON_VR_OPENXR_PREVIEW_H_

#include <array>
#include <cstdint>
#include <string>

namespace melon::vr {

struct PreviewOptions {
  std::uint32_t frame_limit = 0;
};

struct PreviewResult {
  bool success = false;
  std::string message;
  std::uint64_t frames = 0;
  std::uint64_t rendered_frames = 0;
  std::uint64_t tracked_frames = 0;
  std::array<float, 3> head_position{};
  std::array<float, 4> head_orientation{0, 0, 0, 1};
};

PreviewResult RunOpenXrPreview(const PreviewOptions& options = {});
std::string FormatPreviewResult(const PreviewResult& result);

}

#endif
