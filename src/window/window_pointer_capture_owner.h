#ifndef MELON_WINDOW_WINDOW_POINTER_CAPTURE_OWNER_H_
#define MELON_WINDOW_WINDOW_POINTER_CAPTURE_OWNER_H_

#include <atomic>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <utility>
#include <vector>

#include "melon/cursor_image.h"

namespace melon {
namespace window {

struct MouseLock {
  bool center = false;
  bool current_position = false;
  bool reports_current_position = false;
};

using MouseLockQueryCallback = bool (*)(void* context, MouseLock* lock);

enum class CursorShape : std::uint8_t {
  kHidden,
  kArrow,
  kPointer,
  kText,
  kCustom,
};

using CursorImagePtr = std::shared_ptr<const CursorImage>;

struct PointerPosition {
  float x = 0.0f;
  float y = 0.0f;
};

class PointerCaptureBackend {
 public:
  virtual ~PointerCaptureBackend() = default;
  virtual bool Apply(bool relative_mode, CursorShape cursor,
                     const CursorImagePtr& image, bool center_pointer,
                     bool restore_pointer) = 0;
  virtual bool ShowsCursorWhileCaptured() const { return false; }
  virtual void SetPressAnchor(std::optional<PointerPosition>  ) {}
};

class WindowPointerCaptureOwner final {
 public:
  using FrameCounter = std::uint64_t (*)();
  using Clock = std::uint64_t (*)();

  explicit WindowPointerCaptureOwner(PointerCaptureBackend* backend,
                                     FrameCounter presented_frames = nullptr,
                                     Clock now_ms = nullptr);
  ~WindowPointerCaptureOwner();

  WindowPointerCaptureOwner(const WindowPointerCaptureOwner&) = delete;
  WindowPointerCaptureOwner& operator=(const WindowPointerCaptureOwner&) =
      delete;

  bool RegisterQuery(MouseLockQueryCallback callback, void* context);
  void ClearQuery();
  bool Pump(bool text_input_active);
  bool OnRightButton(bool pressed, bool text_input_active,
                     std::optional<PointerPosition> position = std::nullopt);
  void SetGameSessionActive(bool active);
  void SetVrActive(bool active);
  bool OnShiftKeyPressed(bool text_input_active);
  bool TakeCaptureReleaseMotion(std::uint64_t event_ms, bool moved) {
    if (!capture_release_motion_pending_ || !moved ||
        event_ms < capture_release_ms_) {
      return false;
    }
    capture_release_motion_pending_ = false;
    return true;
  }
  bool OnFocusGained(bool text_input_active);
  bool OnFocusLost();
  bool Shutdown();

  void PublishRobloxCursor(CursorShape shape, CursorImagePtr image = nullptr);
  bool DesktopShowsRobloxCursor() const {
    return desktop_shows_roblox_cursor_.load(std::memory_order_relaxed);
  }

  bool TakePointerRecenter() {
    const bool pending = pointer_recenter_pending_;
    pointer_recenter_pending_ = false;
    return pending;
  }

  bool captured() const { return captured_; }
  bool cursor_visible() const { return cursor_ != CursorShape::kHidden; }
  CursorShape cursor() const { return cursor_; }
  const CursorImagePtr& cursor_image() const { return cursor_image_; }

 private:
  friend class WindowPointerCaptureOwnerTestPeer;

  static constexpr std::uint64_t kRobloxCursorLifetimeFrames = 8;
  static constexpr std::uint64_t kNativeUnlockFrames = 3;
  static constexpr std::uint64_t kNativeUnlockMs = 250;
  static constexpr std::uint64_t kPositionLockFrames = 10;
  static constexpr std::uint64_t kPositionLockMs = 150;
  static constexpr std::uint64_t kRightDragReleaseHoldMs = 50;

  std::uint64_t PresentedFrames() const;
  std::uint64_t NowMs() const;

  bool Apply(bool capture, CursorShape cursor, CursorImagePtr image = nullptr,
             bool center_pointer = false, bool restore_pointer = true);
  std::pair<CursorShape, CursorImagePtr> CurrentRobloxCursor();

  PointerCaptureBackend* backend_ = nullptr;
  std::mutex mutex_;
  std::condition_variable condition_;
  MouseLockQueryCallback callback_ = nullptr;
  void* context_ = nullptr;
  std::size_t in_flight_ = 0;
  bool clearing_ = false;
  bool focused_ = true;
  bool right_button_held_ = false;
  bool right_drag_panning_ = false;
  bool right_drag_capturing_ = false;
  bool right_release_hold_ = false;
  std::uint64_t right_release_ms_ = 0;
  std::atomic<bool> game_session_active_{false};
  std::atomic<bool> vr_active_{false};
  bool capture_release_motion_pending_ = false;
  std::uint64_t capture_release_ms_ = 0;
  bool native_unlock_pending_ = false;
  std::uint64_t native_unlock_frame_ = 0;
  std::uint64_t native_unlock_ms_ = 0;
  bool position_lock_pending_ = false;
  bool position_lock_active_ = false;
  std::uint64_t position_lock_frame_ = 0;
  std::uint64_t position_lock_ms_ = 0;
  bool captured_ = false;
  CursorShape cursor_ = CursorShape::kArrow;
  CursorImagePtr cursor_image_;
  bool pointer_centered_ = false;
  bool pointer_recenter_pending_ = false;
  CursorShape capture_cursor_ = CursorShape::kHidden;
  CursorImagePtr capture_cursor_image_;
  FrameCounter presented_frames_ = nullptr;
  Clock now_ms_ = nullptr;
  std::mutex roblox_cursor_mutex_;
  CursorShape roblox_cursor_ = CursorShape::kHidden;
  CursorImagePtr roblox_cursor_image_;
  bool roblox_cursor_reported_ = false;
  std::atomic<bool> desktop_shows_roblox_cursor_{false};
  std::uint64_t roblox_cursor_frame_ = 0;
};

class SdlPointerCaptureBackend final : public PointerCaptureBackend {
 public:
  explicit SdlPointerCaptureBackend(void* window) : window_(window) {}

  bool Apply(bool relative_mode, CursorShape cursor,
             const CursorImagePtr& image, bool center_pointer,
             bool restore_pointer) override;
  bool ShowsCursorWhileCaptured() const override;
  void SetPressAnchor(std::optional<PointerPosition> anchor) override {
    press_anchor_ = anchor;
  }

 private:
  void* CursorFor(CursorShape cursor, const CursorImagePtr& image);

  void* window_ = nullptr;
  void* system_cursors_[4] = {};
  std::vector<std::pair<CursorImagePtr, void*>> custom_cursors_;
  void* current_cursor_ = nullptr;
  float capture_anchor_x_ = 0.0f;
  float capture_anchor_y_ = 0.0f;
  std::optional<PointerPosition> press_anchor_;
  bool relative_mode_ = false;
  bool center_wait_spent_ = false;
  bool pointer_centered_ = false;
  bool capture_anchor_valid_ = false;
  bool anchor_centered_ = false;
};

}
}

#endif
