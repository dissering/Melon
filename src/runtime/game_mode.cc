// SPDX-License-Identifier: Apache-2.0

// The GameMode session state machine, client-library loading (dlmopen
// namespace isolation), and affinity walk/restore live in the Rust
// game-mode crate (crates/game-mode); this file is the thin C++ wrapper
// behind the unchanged header API. The opaque Rust session pointer rides
// in library_handle_; state_/owns_request_/detail_ mirror Rust state.
#include "runtime/game_mode.h"

#include <cstddef>
#include <cstring>
#include <string>
#include <utility>

extern "C" {
int melon_gm_parse_policy(const char* value, int* out);
const char* melon_gm_policy_name(int policy);
int melon_gm_affinity_narrowed(const unsigned char* before,
                               const unsigned char* after);
size_t melon_gm_host_affinity_get();
size_t melon_gm_host_affinity_set();
void* melon_gm_start(int policy);
void* melon_gm_start_bound(int policy, size_t request_start,
                           size_t request_end, size_t query_status,
                           size_t error_string, size_t affinity_get,
                           size_t affinity_set, void* library_handle);
int melon_gm_state(void* session);
int melon_gm_owns(void* session);
char* melon_gm_detail(void* session);
char* melon_gm_stop(void* session);
void melon_gm_free(void* session);
void melon_gm_free_string(char* text);
}

namespace melon {
namespace runtime {
namespace {

static_assert(sizeof(cpu_set_t) == 128,
              "GameMode affinity masks are exchanged as 128-byte sets");

std::string TakeString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_gm_free_string(text);
  return result;
}

template <typename Function>
size_t AddressOf(Function function_pointer) {
  static_assert(sizeof(Function) == sizeof(size_t),
                "function pointers must be pointer-sized");
  size_t address = 0;
  std::memcpy(&address, &function_pointer, sizeof(address));
  return address;
}

template <typename Function>
Function FunctionFromAddress(size_t address) {
  Function function = nullptr;
  std::memcpy(&function, &address, sizeof(function));
  return function;
}

}  // namespace

CpuAffinityApi HostCpuAffinityApi() {
  CpuAffinityApi api;
  api.get = FunctionFromAddress<CpuAffinityApi::GetFn>(
      melon_gm_host_affinity_get());
  api.set = FunctionFromAddress<CpuAffinityApi::SetFn>(
      melon_gm_host_affinity_set());
  return api;
}

bool CpuAffinityNarrowed(const cpu_set_t& before, const cpu_set_t& after) {
  return melon_gm_affinity_narrowed(
             reinterpret_cast<const unsigned char*>(&before),
             reinterpret_cast<const unsigned char*>(&after)) != 0;
}

bool ParseGameModePolicy(std::string_view value, GameModePolicy* policy) {
  if (policy == nullptr) {
    return false;
  }
  const std::string text(value);
  int parsed = 0;
  if (melon_gm_parse_policy(text.c_str(), &parsed) == 0) {
    return false;
  }
  *policy = static_cast<GameModePolicy>(parsed);
  return true;
}

const char* GameModePolicyName(GameModePolicy policy) {
  return melon_gm_policy_name(static_cast<int>(policy));
}

GameModeSession::~GameModeSession() {
  if (library_handle_ != nullptr) {
    melon_gm_free(library_handle_);
    library_handle_ = nullptr;
  }
}

GameModeSession::GameModeSession(GameModeSession&& other) noexcept
    : api_(other.api_),
      library_handle_(std::exchange(other.library_handle_, nullptr)),
      state_(other.state_),
      owns_request_(std::exchange(other.owns_request_, false)),
      detail_(std::move(other.detail_)) {
  other.api_ = {};
  other.state_ = GameModeSessionState::kStopped;
}

GameModeSession GameModeSession::Start(GameModePolicy policy) {
  GameModeSession session;
  session.library_handle_ =
      melon_gm_start(static_cast<int>(policy));
  session.state_ = static_cast<GameModeSessionState>(
      melon_gm_state(session.library_handle_));
  session.owns_request_ =
      melon_gm_owns(session.library_handle_) != 0;
  session.detail_ = TakeString(melon_gm_detail(session.library_handle_));
  return session;
}

GameModeSession GameModeSession::StartWithClientForTesting(
    GameModePolicy policy, GameModeClientApi api) {
  return StartBound(policy, api, {}, nullptr);
}

GameModeSession GameModeSession::StartWithClientForTesting(
    GameModePolicy policy, GameModeClientApi api, CpuAffinityApi affinity) {
  return StartBound(policy, api, affinity, nullptr);
}

GameModeSession GameModeSession::StartBound(GameModePolicy policy,
                                            GameModeClientApi api,
                                            CpuAffinityApi affinity,
                                            void* library_handle) {
  GameModeSession session;
  session.api_ = api;
  session.library_handle_ = melon_gm_start_bound(
      static_cast<int>(policy), AddressOf(api.request_start),
      AddressOf(api.request_end), AddressOf(api.query_status),
      AddressOf(api.error_string), AddressOf(affinity.get),
      AddressOf(affinity.set), library_handle);
  session.state_ = static_cast<GameModeSessionState>(
      melon_gm_state(session.library_handle_));
  session.owns_request_ =
      melon_gm_owns(session.library_handle_) != 0;
  session.detail_ = TakeString(melon_gm_detail(session.library_handle_));
  return session;
}

Status GameModeSession::Stop() {
  if (library_handle_ == nullptr) {
    return Status::Ok();
  }
  char* error_message = melon_gm_stop(library_handle_);
  state_ = static_cast<GameModeSessionState>(
      melon_gm_state(library_handle_));
  owns_request_ = melon_gm_owns(library_handle_) != 0;
  detail_ = TakeString(melon_gm_detail(library_handle_));
  if (error_message == nullptr) {
    return Status::Ok();
  }
  detail_ = TakeString(error_message);
  return Status::Error(StatusCode::kPlatformError, detail_);
}

void GameModeSession::CloseLibrary() {
  // Library lifetime is owned by the Rust session (closed by its
  // stop/drop paths); the C++ handle field holds the session pointer,
  // which the destructor releases.
}

}  // namespace runtime
}  // namespace melon
