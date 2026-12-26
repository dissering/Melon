#ifndef MELON_VR_VIRTUAL_KEYBOARD_H_
#define MELON_VR_VIRTUAL_KEYBOARD_H_

#include <cstdint>
#include <filesystem>
#include <string>
#include <vector>

#include "melon/vr/emoji_catalog.h"
#include "melon/vr/vr_pose_math.h"

namespace melon::vr {

struct VirtualKeyboardHost {
  void* context = nullptr;
  bool (*input_requested)(void* context) = nullptr;
  void (*commit_text)(void* context, const char* utf8) = nullptr;
  void (*press_key)(void* context, std::uint32_t scancode, bool ctrl) = nullptr;
};

void SetVirtualKeyboardStateFile(const std::filesystem::path& file);
std::filesystem::path VirtualKeyboardStateFile();

bool LoadVirtualKeyboardPlacement(const std::filesystem::path& file,
                                  pose::Pose* relative);
bool SaveVirtualKeyboardPlacement(const std::filesystem::path& file,
                                  const pose::Pose& relative);

void SetVirtualKeyboardHost(const VirtualKeyboardHost* host);
VirtualKeyboardHost CurrentVirtualKeyboardHost();

struct VirtualKeyboardText {
  std::string utf8;
  int cursor_utf16 = 0;
  bool password = false;
  std::uint64_t revision = 0;
};
void SetVirtualKeyboardText(const char* utf8, std::size_t size,
                            int cursor_utf16, bool password);
void ClearVirtualKeyboardText();
VirtualKeyboardText CurrentVirtualKeyboardText();

enum class VirtualKeyAction {
  kText,
  kBackspace,
  kEnter,
  kTab,
  kShift,
  kCapsLock,
  kSpace,
  kClose,
  kLeft,
  kRight,
  kSelectAll,
  kPaste,
  kEmoji,
  kLetters,
  kEmojiGroup,
};

struct VirtualKey {
  std::string label;
  std::string text;
  std::string shift_text;
  VirtualKeyAction action = VirtualKeyAction::kText;
  std::vector<std::string> alternates;
  int group = -1;
  bool emoji = false;
  float u0 = 0.f, v0 = 0.f, u1 = 0.f, v1 = 0.f;
};

struct VirtualKeyboardPointer {
  bool valid = false;
  pose::Pose aim{};
  float trigger = 0.f;
  float thumbstick_x = 0.f;
  float thumbstick_y = 0.f;
};

struct VirtualKeyPress {
  std::uint32_t scancode = 0;
  bool ctrl = false;
  bool operator==(const VirtualKeyPress& other) const {
    return scancode == other.scancode && ctrl == other.ctrl;
  }
};

struct VirtualKeyboardOutput {
  std::vector<std::string> text;
  std::vector<VirtualKeyPress> keys;
  bool haptic[2] = {false, false};
};

struct VirtualKeyboardAccents {
  int hand = -1;
  int key = -1;
  std::vector<VirtualKey> cells;
  int selected = -1;
};

bool IntersectVirtualKeyboardPanel(const pose::Pose& quad, float width,
                                   float height, const pose::Pose& aim,
                                   float* u, float* v, float* distance);

class VirtualKeyboard {
 public:
  static constexpr int kTextureWidth = 1500;
  static constexpr int kTextureHeight = 684;
  static constexpr float kPanelWidthMetres = 0.60f;
  static constexpr float kPanelHeightMetres =
      kPanelWidthMetres * kTextureHeight / kTextureWidth;
  static constexpr float kFieldFraction = 120.f / 684.f;
  static constexpr float kBodyFraction = 620.f / 684.f;
  static constexpr float kHandleU0 = 0.38f;
  static constexpr float kHandleU1 = 0.62f;
  static constexpr int kColumns = 15;
  static constexpr int kRows = 5;

  VirtualKeyboard();

  void Show(const pose::Pose& head);
  void Hide();
  bool visible() const { return visible_; }
  const pose::Pose& panel_pose() const { return panel_; }
  void SetEmojiCatalog(EmojiCatalog catalog);
  bool emoji_mode() const { return emoji_mode_; }
  int emoji_group() const { return emoji_group_; }
  int emoji_scroll() const { return emoji_scroll_; }
  int emoji_rows() const;

  void SetPlacement(const pose::Pose& relative);
  bool TakePlacementChanged(pose::Pose* relative);

  void SetHead(const pose::Pose& head) {
    head_ = head;
    head_valid_ = true;
  }

  void SetText(const VirtualKeyboardText& text);
  const std::string& text() const { return text_.utf8; }
  int text_cursor_utf16() const { return text_.cursor_utf16; }
  bool text_password() const { return text_.password; }

  VirtualKeyboardOutput Update(std::uint64_t now_ns,
                               const VirtualKeyboardPointer (&pointers)[2]);

  bool CapturesTrigger(int hand) const;
  bool CapturesThumbstick(int hand) const;

  const std::vector<VirtualKey>& keys() const;
  int hovered_key(int hand) const { return hands_[hand & 1].hovered; }
  int pressed_key(int hand) const { return hands_[hand & 1].pressed; }
  const VirtualKeyboardAccents& accents() const { return accents_; }
  bool handle_hovered() const;
  bool dragging() const { return hands_[0].dragging || hands_[1].dragging; }
  bool cursor(int hand, float* u, float* v) const;
  bool shifted() const { return shift_; }
  bool caps_lock() const { return caps_lock_; }

  std::uint64_t revision() const { return revision_; }

 private:
  struct Hand {
    int hovered = -1;
    int pressed = -1;
    bool trigger_down = false;
    bool captured = false;
    bool over_panel = false;
    bool over_handle = false;
    bool dragging = false;
    float drag_distance = 0.f;
    pose::Vec3 drag_offset{};
    float u = 0.f, v = 0.f;
    std::uint64_t pressed_at_ns = 0;
    std::uint64_t repeat_at_ns = 0;
    int stick_direction = 0;
    std::uint64_t stick_repeat_at_ns = 0;
    int scroll_direction = 0;
    std::uint64_t scroll_repeat_at_ns = 0;
    bool scrolling = false;
    float scroll_anchor_v = 0.f;
    int scroll_anchor = 0;
  };

  void RebuildLayout();
  int KeyAt(float u, float v) const;
  bool OverPanelBody(float u, float v) const;
  static bool OverHandle(float u, float v);
  std::string Output(const VirtualKey& key) const;
  void Activate(const VirtualKey& key, VirtualKeyboardOutput* output);
  void Commit(const std::string& text, VirtualKeyboardOutput* output);
  void OpenAccents(int hand, int key);
  void CloseAccents();
  void Drag(Hand* hand, const VirtualKeyboardPointer& pointer);
  void ScrollEmoji(int row);
  void RememberPlacement();
  void Touch() { ++revision_; }

  bool visible_ = false;
  bool shift_ = false;
  bool caps_lock_ = false;
  pose::Pose panel_{};
  pose::Pose head_{};
  bool head_valid_ = false;
  VirtualKeyboardText text_;
  Hand hands_[2];
  bool release_pending_[2] = {false, false};
  std::uint64_t cursor_drawn_ns_ = 0;
  std::vector<VirtualKey> keys_;
  VirtualKeyboardAccents accents_;
  EmojiCatalog emoji_;
  bool emoji_mode_ = false;
  int emoji_group_ = 0;
  int emoji_scroll_ = 0;
  bool placement_valid_ = false;
  bool placement_changed_ = false;
  pose::Pose placement_{};
  std::uint64_t revision_ = 1;
};

class VirtualKeyboardRasterizer {
 public:
  VirtualKeyboardRasterizer();
  ~VirtualKeyboardRasterizer();
  VirtualKeyboardRasterizer(const VirtualKeyboardRasterizer&) = delete;
  VirtualKeyboardRasterizer& operator=(const VirtualKeyboardRasterizer&) =
      delete;

  bool Draw(const VirtualKeyboard& keyboard, std::vector<std::uint8_t>* rgba);

 private:
  struct Impl;
  Impl* impl_ = nullptr;
};

}

#endif
