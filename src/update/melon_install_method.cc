#include "update/melon_install_method.h"

#include <nlohmann/json.hpp>
#include <utility>

#include <fcntl.h>
#include <spawn.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <cerrno>
#include <cstdlib>
#include <fstream>
#include <iterator>
#include <vector>

extern char** environ;

extern "C" {
const char* melon_um_kind_name(int kind);
char* melon_um_os_release_field(const char* text, const char* key);
char* melon_um_detect(const char* input_json);
void melon_um_free_string(char* text);
}

namespace melon::update {
namespace {

using Path = std::filesystem::path;

bool Under(const Path& path, std::string_view prefix) {
  return path.string().rfind(prefix, 0) == 0;
}

// stdout of `argv`, or nullopt when it fails to run or exits nonzero.
std::optional<std::string> Capture(const std::vector<std::string>& argv) {
  int pipe_fds[2];
  if (pipe2(pipe_fds, O_CLOEXEC) != 0) return std::nullopt;
  posix_spawn_file_actions_t actions;
  posix_spawn_file_actions_init(&actions);
  posix_spawn_file_actions_adddup2(&actions, pipe_fds[1], STDOUT_FILENO);
  posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null",
                                   O_WRONLY, 0);
  std::vector<char*> args;
  for (const std::string& arg : argv) {
    args.push_back(const_cast<char*>(arg.c_str()));
  }
  args.push_back(nullptr);
  pid_t pid = -1;
  const int spawned =
      posix_spawnp(&pid, args[0], &actions, nullptr, args.data(), environ);
  posix_spawn_file_actions_destroy(&actions);
  close(pipe_fds[1]);
  if (spawned != 0) {
    close(pipe_fds[0]);
    return std::nullopt;
  }
  std::string out;
  std::array<char, 512> buffer{};
  for (ssize_t n; (n = read(pipe_fds[0], buffer.data(), buffer.size())) != 0;) {
    if (n < 0) {
      if (errno == EINTR) continue;
      break;
    }
    if (out.size() < 4096) out.append(buffer.data(), static_cast<std::size_t>(n));
  }
  close(pipe_fds[0]);
  int status = 0;
  pid_t waited = -1;
  while ((waited = waitpid(pid, &status, 0)) < 0 && errno == EINTR) {
  }
  if (waited != pid || !WIFEXITED(status) || WEXITSTATUS(status) != 0) {
    return std::nullopt;
  }
  while (!out.empty() && (out.back() == '\n' || out.back() == ' ')) {
    out.pop_back();
  }
  return out;
}

std::optional<std::string> PackageOwner(std::string_view manager,
                                        const Path& path) {
  std::optional<std::string> out;
  if (manager == "pacman") out = Capture({"pacman", "-Qqo", path.string()});
  if (manager == "dpkg") {
    // "melon: /usr/bin/melon-core"; a diversion or several owners are
    // ambiguous.
    out = Capture({"dpkg-query", "-S", path.string()});
    if (out) {
      out = out->find('\n') == std::string::npos ? out->substr(0, out->find(':'))
                                                 : std::string();
    }
  }
  if (manager == "rpm") {
    out = Capture({"rpm", "-qf", "--qf", "%{NAME}", path.string()});
  }
  if (!out || out->empty() || out->find_first_of(" \n") != std::string::npos) {
    return std::nullopt;
  }
  return out;
}

bool OnPath(std::string_view program) {
  const char* path = std::getenv("PATH");
  std::string_view dirs = path != nullptr && *path != '\0'
                              ? path
                              : "/usr/local/bin:/usr/bin:/bin";
  while (!dirs.empty()) {
    const std::size_t colon = dirs.find(':');
    const std::string_view dir = dirs.substr(0, colon);
    if (!dir.empty() &&
        access((std::string(dir) + "/" + std::string(program)).c_str(),
               X_OK) == 0) {
      return true;
    }
    if (colon == std::string_view::npos) break;
    dirs.remove_prefix(colon + 1);
  }
  return false;
}

std::string OsReleaseField(const std::string& text, std::string_view key) {
  char* raw = melon_um_os_release_field(text.c_str(),
                                        std::string(key).c_str());
  std::string result = raw != nullptr ? raw : "";
  melon_um_free_string(raw);
  return result;
}

}  // namespace

std::string_view InstallKindName(InstallKind kind) {
  return melon_um_kind_name(static_cast<int>(kind));
}

InstallMethod DetectInstallMethod(const InstallProbe& probe) {
  // Probe answers are pre-evaluated for the fixed candidate name sets the
  // Rust detection logic consults (pacman/dpkg/rpm, the AUR helpers, and
  // pkexec); owners are only queried for managers present, as in C++.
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
       appimage_present
           ? nlohmann::json(*probe.appimage_variable)
           : nullptr},
      {"appimage_writable",
       appimage_present &&
           probe.writable_regular_file(*probe.appimage_variable)},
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
  std::error_code error;
  probe.executable = std::filesystem::read_symlink("/proc/self/exe", error);
  // APPIMAGE passes on to every child, so it names this copy only while the
  // updater runs from the AppImage's own mount.
  const char* appimage = std::getenv("APPIMAGE");
  const char* appdir = std::getenv("APPDIR");
  std::string mount =
      appdir != nullptr ? Path(appdir).lexically_normal().string() : std::string();
  if (!mount.empty() && mount.back() != '/') mount += '/';
  if (appimage != nullptr && mount.size() > 1 && Under(probe.executable, mount)) {
    probe.appimage_variable = appimage;
  }
  const char* flatpak_id = std::getenv("FLATPAK_ID");
  probe.flatpak = access("/.flatpak-info", F_OK) == 0 ||
                  (flatpak_id != nullptr && *flatpak_id != '\0');
  std::ifstream os_release("/etc/os-release");
  if (!os_release) os_release.open("/usr/lib/os-release");
  const std::string text((std::istreambuf_iterator<char>(os_release)),
                         std::istreambuf_iterator<char>());
  probe.os_id = OsReleaseField(text, "ID");
  probe.os_version_id = OsReleaseField(text, "VERSION_ID");
  probe.owner = PackageOwner;
  probe.has_program = [](std::string_view program) {
    return OnPath(program == "dpkg" ? "dpkg-query" : program);
  };
  probe.writable_regular_file = [](const Path& file) {
    struct stat info {};
    return lstat(file.c_str(), &info) == 0 && S_ISREG(info.st_mode) &&
           access(file.parent_path().c_str(), W_OK) == 0 &&
           access(file.c_str(), W_OK) == 0;
  };
  return probe;
}

}  // namespace melon::update
