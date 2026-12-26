
#ifndef MELON_RUNTIME_SERVER_HISTORY_H_
#define MELON_RUNTIME_SERVER_HISTORY_H_

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace melon::session {

struct PastServer {
  std::int64_t place_id = 0;
  std::string job_id;
  bool public_server = false;
  std::int64_t last_played = 0;
  std::string place_name;
  std::string icon_url;
  std::string region;
  std::string join_type;
  std::string access_code;
  std::string link_code;
};

bool operator==(const PastServer& a, const PastServer& b);
inline bool operator!=(const PastServer& a, const PastServer& b) {
  return !(a == b);
}

using ServerList = std::vector<PastServer>;

inline constexpr int kServerHistoryDefault = 20;
inline constexpr int kServerHistoryMax = 100;

std::optional<int> ParseServerHistoryLimit(std::string_view value);

std::filesystem::path ServerHistoryFile(const std::filesystem::path& state_root);
ServerList ReadServerHistory(const std::filesystem::path& file);

void AddServer(ServerList& list, PastServer server, std::size_t keep);

bool UpdateServerHistory(const std::filesystem::path& file,
                         const std::function<void(ServerList&)>& change,
                         std::string* error);

std::string RejoinLink(const PastServer& server);
bool CanRejoin(const PastServer& server);

std::string InviteLink(const PastServer& server);

struct GameJoinLine {
  std::string job_id;
  std::int64_t place_id = 0;
};
std::optional<GameJoinLine> ParseGameJoinLog(std::string_view message);

}

#endif
