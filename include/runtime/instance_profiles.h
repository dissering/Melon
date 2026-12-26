#ifndef MELON_RUNTIME_INSTANCE_PROFILES_H_
#define MELON_RUNTIME_INSTANCE_PROFILES_H_

#include <string>
#include <vector>

namespace melon {
namespace runtime {

// One Melon instance as the launcher sees it: an isolated account slot.
// The default instance uses the normal XDG roots; named instances live under
// <state_root>/instances/<name>.
struct InstanceProfile {
  std::string name;
  bool is_default = false;
  std::string record_dir;
  std::string data_root;
  std::string config_root;
  std::string auth_dir;
  bool running = false;
  long long pid = 0;
  bool signed_in = false;
  std::string username;
  std::string user_id;
  // For an account entry: every instance signed in to this account.
  std::vector<std::string> instance_names;
};

struct InstanceList {
  std::vector<InstanceProfile> instances;
  // Unique accounts: instances signed in to the same Roblox account are
  // merged into one entry (its `name` is the instance to use).
  std::vector<InstanceProfile> accounts;
  std::string selected;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

// Reads the account identity (username, user id) from a .ROBLOSECURITY cookie.
// Empty when the cookie carries no readable identity.
std::string ParseRobloxCookieIdentity(const std::string& cookie,
                                      std::string* user_id);

InstanceList ListMelonInstances(const std::string& state_root,
                                  const std::string& data_root,
                                  const std::string& config_root,
                                  const std::string& default_lock_file);

// Creates (or reuses, when not running) the next instance. It shares the
// default instance's Roblox payloads (the APK, library and assets) by
// symlink and copies the Melon config from `source` once; its Roblox data
// and sign-in are its own, so it can sign in to another account and save it.
InstanceProfile PrepareMelonInstance(const std::string& state_root,
                                       const std::string& default_data_root,
                                       const InstanceProfile& source,
                                       const std::string& name,
                                       std::string* error);

bool SelectMelonInstance(const std::string& state_root, const std::string& name,
                          std::string* error);

// Replaces duplicate per-instance payload copies with symlinks to the
// default instance's shared payloads (never touching running instances).
// Returns the instance names that were converted.
std::vector<std::string> ShareMelonPayloads(const std::string& state_root,
                                            const std::string& default_data_root,
                                            std::string* error);

}  // namespace runtime
}  // namespace melon

#endif  // MELON_RUNTIME_INSTANCE_PROFILES_H_
