# cmake -DINPUT=<file> -DOUTPUT=<header> -P MelonEmbedResource.cmake
# GResource data must stay 8-byte aligned, hence alignas.
file(READ "${INPUT}" hex HEX)
string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1," bytes "${hex}")
string(REGEX REPLACE "((0x[0-9a-f][0-9a-f],){16})" "\\1\n    " bytes "${bytes}")
file(WRITE "${OUTPUT}" "#ifndef MELON_UI_ICON_RESOURCE_DATA_H_
#define MELON_UI_ICON_RESOURCE_DATA_H_

#include <cstddef>

namespace melon::ui::internal {

alignas(8) inline constexpr unsigned char kMelonIconResource[] = {
    ${bytes}
};
inline constexpr std::size_t kMelonIconResourceSize =
    sizeof(kMelonIconResource);

}  // namespace melon::ui::internal

#endif  // MELON_UI_ICON_RESOURCE_DATA_H_
")
