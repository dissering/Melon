#ifndef MELON_COMPAT_BIONIC_DNS_RUNTIME_H_
#define MELON_COMPAT_BIONIC_DNS_RUNTIME_H_

#include <netdb.h>
#include <sys/socket.h>

#include <cstdint>
#include <string_view>

namespace melon {
namespace compat {

struct BionicAddressInfo {
  int ai_flags = 0;
  int ai_family = 0;
  int ai_socktype = 0;
  int ai_protocol = 0;
  socklen_t ai_addrlen = 0;
  char* ai_canonname = nullptr;
  sockaddr* ai_addr = nullptr;
  BionicAddressInfo* ai_next = nullptr;
};

constexpr int kBionicAddressInfoNameNotFound = 8;

bool IsBlockedCrashReportUploadHost(std::string_view host) noexcept;

int BionicGetAddressInfo(const char* node, const char* service,
                         const BionicAddressInfo* hints,
                         BionicAddressInfo** result) noexcept;
void BionicFreeAddressInfo(BionicAddressInfo* info) noexcept;
int HostNameInfoFlags(int bionic_flags) noexcept;
int BionicGetNameInfo(const sockaddr* address, socklen_t address_length,
                      char* host, socklen_t host_length, char* service,
                      socklen_t service_length, int flags) noexcept;
hostent* BionicGetHostByName(const char* name) noexcept;

}
}

extern "C" {

int melon_bionic_getaddrinfo(
    const char* node, const char* service,
    const melon::compat::BionicAddressInfo* hints,
    melon::compat::BionicAddressInfo** result);
void melon_bionic_freeaddrinfo(melon::compat::BionicAddressInfo* info);
int melon_bionic_getnameinfo(const sockaddr* address,
                                socklen_t address_length, char* host,
                                socklen_t host_length, char* service,
                                socklen_t service_length, int flags);
hostent* melon_bionic_gethostbyname(const char* name);

}

#endif
