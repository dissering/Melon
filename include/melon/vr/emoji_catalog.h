#ifndef MELON_VR_EMOJI_CATALOG_H_
#define MELON_VR_EMOJI_CATALOG_H_

#include <cstdint>
#include <filesystem>
#include <string>
#include <vector>

namespace melon::vr {

struct Emoji {
  std::string utf8;
  std::vector<std::string> variants;
};

struct EmojiGroup {
  std::vector<Emoji> emoji;
};

struct EmojiCatalog {
  std::vector<EmojiGroup> groups;
  std::size_t size() const;
  bool empty() const { return groups.empty(); }
};

EmojiCatalog LoadEmojiCatalog(const std::vector<std::filesystem::path>& fonts);

EmojiCatalog BuildEmojiCatalog(std::vector<std::u32string> sequences);

std::vector<std::filesystem::path> PayloadEmojiFonts();

}

#endif
