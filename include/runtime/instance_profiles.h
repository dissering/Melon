#ifndef MELON_RUNTIME_INSTANCE_PROFILES_H_
#define MELON_RUNTIME_INSTANCE_PROFILES_H_

#include <string>
#include <vector>

namespace melon {
namespace runtime {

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
  std::vector<std::string> instance_names;
};

struct InstanceList {
  std::vector<InstanceProfile> instances;
  std::vector<InstanceProfile> accounts;
  std::string selected;
  std::string error;

  explicit operator bool() const { return error.empty(); }
};

std::string ParseRobloxCookieIdentity(const std::string& cookie,
                                      std::string* user_id);

InstanceList ListMelonInstances(const std::string& state_root,
                                  const std::string& data_root,
                                  const std::string& config_root,
                                  const std::string& default_lock_file);

InstanceProfile PrepareMelonInstance(const std::string& state_root,
                                       const std::string& default_data_root,
                                       const InstanceProfile& source,
                                       const std::string& name,
                                       std::string* error);

bool SelectMelonInstance(const std::string& state_root, const std::string& name,
                          std::string* error);

std::vector<std::string> ShareMelonPayloads(const std::string& state_root,
                                            const std::string& default_data_root,
                                            std::string* error);

}
}

#endif
