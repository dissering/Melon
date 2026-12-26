#ifndef MELON_RUNTIME_HUD_FONT_H_
#define MELON_RUNTIME_HUD_FONT_H_

#include <mutex>
#include <string>

typedef struct TTF_Font TTF_Font;

namespace melon::runtime {

std::string RobloxFontPath(const char* file);

std::string HudFontPath(const char* file, const char* family, int weight);

std::string OverlaidHudFontPath(const char* file, const char* family, int weight);

TTF_Font* OpenTtfFont(const char* path, float point_size);
void CloseTtfFont(TTF_Font* font);
std::mutex& TtfFaceLock();

}

#endif
