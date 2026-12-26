#ifndef MELON_PLATFORM_TEXT_CLIPBOARD_H_
#define MELON_PLATFORM_TEXT_CLIPBOARD_H_

#include <memory>
#include <string>

#include "melon/status.h"

namespace melon {
namespace platform {

class TextClipboard {
 public:
  virtual ~TextClipboard() = default;

  virtual Status ReadText(std::string* text) = 0;
  virtual Status WriteText(const std::string& text) = 0;
};

std::unique_ptr<TextClipboard> CreateSdlTextClipboard();

}
}

#endif
