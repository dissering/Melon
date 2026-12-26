// SPDX-License-Identifier: Apache-2.0

#include "update/melon_install_method.h"

#include <string>

#include <nlohmann/json.hpp>

extern "C" {
const char* melon_um_kind_name(int kind);
char* melon_um_detect(const char* input_json);
char* melon_um_system_probe();
char* melon_um_owner(const char* manager, const char* path);
int melon_um_on_path(const char* program);
int melon_um_writable_regular(const char* path);
void melon_um_free_string(char* text);
}

namespace melon::update {
namespace {

std::string TakeUmString(char* text) {
  std::string result = text != nullptr ? text : "";
  melon_um_free_string(text);
  return result;
}

}

std::string_view InstallKindName(InstallKind kind) {
  return melon_um_kind_name(static_cast<int>(kind));
}

InstallMethod DetectInstallMethod(const InstallProbe& probe) {
  nlohmann::json programs = nlohmann::json::object();
  for (const char* name :
       {"pacman", "dpkg", "rpm", "paru", "yay", "pikaur", "aura", "trizen",
        "pkexec"}) {
    programs[name] = probe.has_program(name);
  }
  nlohmann::json owners = nlohmann::json::object();
  for (const char* manager : {"pacman", "dpkg", "rpm"}) {
    if (probe.has_program(manager)) {
      if (auto owner = probe.owner(manager, probe.executable)) {
        owners[manager] = *owner;
      }
    }
  }
  const bool appimage_present =
      probe.appimage_variable.has_value() && !probe.appimage_variable->empty();
  const nlohmann::json input = {
      {"flatpak", probe.flatpak},
      {"appimage_variable",
       appimage_present ? nlohmann::json(*probe.appimage_variable) : nullptr},
      {"appimage_writable",
       appimage_present && probe.writable_regular_file(*probe.appimage_variable)},
      {"executable", probe.executable.string()},
      {"os_id", probe.os_id},
      {"os_version_id", probe.os_version_id},
      {"programs", std::move(programs)},
      {"owners", std::move(owners)},
  };
  char* raw = melon_um_detect(input.dump().c_str());
  InstallMethod method;
  if (raw == nullptr) {
    method.kind = InstallKind::kSource;
    method.reason = "Built from source; update the checkout and build again.";
    return method;
  }
  const std::string contents = raw;
  melon_um_free_string(raw);
  const auto blob = nlohmann::json::parse(contents, nullptr, false);
  if (blob.is_discarded() || !blob.is_object()) {
    method.kind = InstallKind::kSource;
    method.reason = "Built from source; update the checkout and build again.";
    return method;
  }
  method.kind = static_cast<InstallKind>(blob.value("kind", 6));
  method.appimage = blob.value("appimage", std::string());
  method.package = blob.value("package", std::string());
  method.distro_version = blob.value("distro_version", std::string());
  method.self_update = blob.value("self_update", false);
  method.command = blob.value("command", std::string());
  method.reason = blob.value("reason", std::string());
  return method;
}

InstallProbe SystemInstallProbe() {
  InstallProbe probe;
  const auto blob =
      nlohmann::json::parse(TakeUmString(melon_um_system_probe()), nullptr,
                            false);
  if (!blob.is_discarded() && blob.is_object()) {
    probe.executable = blob.value("executable", std::string());
    if (blob.contains("appimage_variable") &&
        blob["appimage_variable"].is_string()) {
      probe.appimage_variable =
          blob["appimage_variable"].get<std::string>();
    }
    probe.flatpak = blob.value("flatpak", false);
    probe.os_id = blob.value("os_id", std::string());
    probe.os_version_id = blob.value("os_version_id", std::string());
  }
  probe.owner = [](std::string_view manager,
                   const std::filesystem::path& path)
      -> std::optional<std::string> {
    char* raw = melon_um_owner(std::string(manager).c_str(),
                               path.string().c_str());
    if (raw == nullptr) return std::nullopt;
    std::string result = raw;
    melon_um_free_string(raw);
    return result;
  };
  probe.has_program = [](std::string_view program) {
    return melon_um_on_path(std::string(program).c_str()) != 0;
  };
  probe.writable_regular_file = [](const std::filesystem::path& file) {
    return melon_um_writable_regular(file.string().c_str()) != 0;
  };
  return probe;
}

}
