#ifndef MELON_COMPAT_WEB_VIEW_PROTOCOL_CONTRACT_H_
#define MELON_COMPAT_WEB_VIEW_PROTOCOL_CONTRACT_H_

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <optional>
#include <string_view>


namespace melon::compat {

inline constexpr std::size_t kWebViewProtocolInitializerScanBytes = 128;
inline constexpr std::size_t kWebViewProtocolGetterBytesX86_64 = 44;
inline constexpr std::size_t kWebViewProtocolGetterBytesArm64 = 60;

namespace web_view_protocol_contract_detail {

inline bool MatchesMasked(std::string_view code, std::size_t offset,
                          std::string_view pattern,
                          std::string_view wildcard) {
  if (offset > code.size() || code.size() - offset < pattern.size()) {
    return false;
  }
  for (std::size_t index = 0; index < pattern.size(); ++index) {
    if (wildcard[index] == 'x') continue;
    if (code[offset + index] != pattern[index]) return false;
  }
  return true;
}

inline std::uint32_t Word(std::string_view code, std::size_t index) {
  std::uint32_t word = 0;
  for (std::size_t byte = 0; byte < 4; ++byte) {
    word |= static_cast<std::uint32_t>(
                static_cast<unsigned char>(code[index * 4 + byte]))
            << (8 * byte);
  }
  return word;
}

struct MaskedWord {
  std::uint32_t mask;
  std::uint32_t value;
};

inline constexpr std::uint32_t kExact = 0xffffffffU;
inline constexpr std::uint32_t kAdrpMask = 0x9f00001fU;
inline constexpr std::uint32_t kAddImmediateMask = 0xffc003ffU;

}

inline std::optional<std::uintptr_t> FindWebViewProtocolGetterCallX86_64(
    std::string_view code, std::uintptr_t address) {
  using web_view_protocol_contract_detail::MatchesMasked;
  if (!MatchesMasked(code, 0, "\x55\x48\x89\xe5", "....")) {
    return std::nullopt;
  }
  static constexpr std::string_view kCallSite(
      "\x48\x8d\x5d\x00\x48\x89\xdf\xe8\x00\x00\x00\x00\x48\x8b\x1b\x48\x8b\x43"
      "\x18",
      19);
  static constexpr std::string_view kCallSiteWildcard("...x....xxxx.......");
  static constexpr std::size_t kCallDisplacement = 8;
  const std::string_view window =
      code.substr(0, kWebViewProtocolInitializerScanBytes);
  std::optional<std::size_t> call_site;
  for (std::size_t offset = 0; offset < window.size(); ++offset) {
    if (MatchesMasked(window, offset, kCallSite, kCallSiteWildcard)) {
      if (call_site.has_value()) return std::nullopt;
      call_site = offset;
    }
  }
  if (!call_site.has_value()) return std::nullopt;
  std::int32_t displacement = 0;
  std::memcpy(&displacement, window.data() + *call_site + kCallDisplacement,
              sizeof(displacement));
  const std::uintptr_t next_instruction =
      address + *call_site + kCallDisplacement + sizeof(displacement);
  return next_instruction +
         static_cast<std::uintptr_t>(static_cast<std::intptr_t>(displacement));
}

inline bool HasWebViewProtocolGetterContractX86_64(std::string_view code) {
  return web_view_protocol_contract_detail::MatchesMasked(
      code, 0,
      std::string_view(
          "\x55\x48\x89\xe5\x53\x50\x48\x89\xfb\x8a\x05\x00\x00\x00\x00\x84\xc0"
          "\x74\x19\x48\x8d\x3d\x00\x00\x00\x00\xe8\x59\x00\x00\x00\x48\x89\x03"
          "\x48\x89\xd8\x48\x83\xc4\x08\x5b\x5d\xc3",
          kWebViewProtocolGetterBytesX86_64),
      "...........xxxx.......xxxx..................");
}

inline std::optional<std::uintptr_t> FindWebViewProtocolGetterCallArm64(
    std::string_view code, std::uintptr_t address) {
  using web_view_protocol_contract_detail::Word;
  const std::size_t words =
      code.substr(0, kWebViewProtocolInitializerScanBytes).size() / 4;
  std::optional<std::uintptr_t> getter;
  for (std::size_t index = 0; index + 4 <= words; ++index) {
    const std::uint32_t slot_address = Word(code, index);
    const std::uint32_t call = Word(code, index + 1);
    const std::uint32_t handle_load = Word(code, index + 2);
    const std::uint32_t protocol_load = Word(code, index + 3);
    if ((slot_address & 0xffc003ffU) != 0x910003e8U) continue;
    if ((call & 0xfc000000U) != 0x94000000U) continue;
    if ((handle_load & 0xffc003e0U) != 0xf94003e0U) continue;
    const std::uint32_t slot = (slot_address >> 10) & 0xfffU;
    if (((handle_load >> 10) & 0xfffU) * 8 != slot) continue;
    const std::uint32_t handle_register = handle_load & 0x1fU;
    if (protocol_load != (0xf9400c08U | (handle_register << 5))) continue;
    if (getter.has_value()) return std::nullopt;
    const std::int64_t imm26 = call & 0x03ffffffU;
    const std::int64_t words_from_call =
        (imm26 & 0x02000000) != 0 ? imm26 - 0x04000000 : imm26;
    getter = address + (index + 1) * 4 +
             static_cast<std::uintptr_t>(words_from_call * 4);
  }
  return getter;
}

inline bool HasWebViewProtocolGetterContractArm64(std::string_view code) {
  using namespace web_view_protocol_contract_detail;
  static constexpr MaskedWord kGetter[] = {
      {kExact, 0xa9be7bfdU},
      {kExact, 0xf9000bf3U},
      {kExact, 0x910003fdU},
      {kAdrpMask, 0x90000009U},
      {kAddImmediateMask, 0x91000129U},
      {kExact, 0xaa0803f3U},
      {kExact, 0x08dffd29U},
      {kExact, 0x36000109U},
      {kAdrpMask, 0x90000000U},
      {kAddImmediateMask, 0x91000000U},
      {kExact, 0x94000017U},
      {kExact, 0xf9000260U},
      {kExact, 0xf9400bf3U},
      {kExact, 0xa8c27bfdU},
      {kExact, 0xd65f03c0U},
  };
  static_assert(sizeof(kGetter) / sizeof(kGetter[0]) * 4 ==
                kWebViewProtocolGetterBytesArm64);
  if (code.size() < kWebViewProtocolGetterBytesArm64) return false;
  for (std::size_t index = 0; index < sizeof(kGetter) / sizeof(kGetter[0]);
       ++index) {
    if ((Word(code, index) & kGetter[index].mask) != kGetter[index].value) {
      return false;
    }
  }
  return true;
}

}

#endif
