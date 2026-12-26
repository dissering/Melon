#ifndef MELON_LIBC_SHIM_LIBC_SHIM_H_
#define MELON_LIBC_SHIM_LIBC_SHIM_H_

#include <cstdio>
#include <dirent.h>
#include <string>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/statvfs.h>
#include <sys/types.h>

namespace libc_shim {

using GuestAllocator = void* (*)(size_t);

enum class HostCaBundleStatus {
  kReady,
  kInvalidOverride,
  kUnavailable,
};

struct HostCaBundleResolution {
  HostCaBundleStatus status = HostCaBundleStatus::kUnavailable;
  std::string host_path;
  bool from_override = false;

  bool ok() const { return status == HostCaBundleStatus::kReady; }
};

void ConfigureGuestAllocator(GuestAllocator allocator) noexcept;

void Install();

HostCaBundleResolution ResolveHostCaBundle();

HostCaBundleResolution ConfigureHostCaBundlePathMappings();

const char* HostCaBundleStatusName(HostCaBundleStatus status);

std::string TranslatePath(const std::string& android_path);

void RegisterPathMapping(const std::string& android_prefix,
                         const std::string& host_prefix);

void ClearPathMappings();

}

extern "C" {
int melon_open(const char* path, int flags, ...);
int melon___open_2(const char* path, int flags);
FILE* melon_fopen(const char* path, const char* mode);
int melon_access(const char* path, int mode);
int melon_stat(const char* path, struct stat* statbuf);
int melon_lstat(const char* path, struct stat* statbuf);
int melon_statvfs(const char* path, struct statvfs* statbuf);
int melon_statfs(const char* path, struct statfs* statbuf);
int melon_mkdir(const char* path, mode_t mode);
DIR* melon_opendir(const char* path);
int melon_rename(const char* old_path, const char* new_path);
int melon_unlink(const char* path);
int melon_rmdir(const char* path);
char* melon_realpath(const char* path, char* resolved_path);
ssize_t melon_readlink(const char* path, char* buf, size_t bufsiz);
ssize_t melon___readlink_chk(const char* path, char* buf, size_t len,
                                size_t buf_len);
}

#endif
