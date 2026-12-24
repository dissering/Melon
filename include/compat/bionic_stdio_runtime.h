#ifndef MELON_COMPAT_BIONIC_STDIO_RUNTIME_H_
#define MELON_COMPAT_BIONIC_STDIO_RUNTIME_H_

#include <sys/types.h>

#include <cstdarg>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cwchar>

namespace melon::compat {

// Android's public LP64 FILE ABI is opaque but has a fixed 152-byte stride.
// Old NDK clients derive stdin/stdout/stderr by indexing the exported __sF
// array, so its size and alignment are part of the binary interface even when
// all actual I/O is delegated to host stdio.
constexpr size_t kBionicFileSize = 152;
constexpr size_t kBionicStandardStreamCount = 3;

}  // namespace melon::compat

extern "C" {

alignas(sizeof(void*)) extern unsigned char
    __sF[melon::compat::kBionicStandardStreamCount]
        [melon::compat::kBionicFileSize];

}  // extern "C"

namespace melon::compat {

inline FILE* TranslateBionicFile(FILE* stream) noexcept {
  const uintptr_t address = reinterpret_cast<uintptr_t>(stream);
  if (__builtin_expect(address == reinterpret_cast<uintptr_t>(&__sF[0]), 0)) {
    return stdin;
  }
  if (__builtin_expect(address == reinterpret_cast<uintptr_t>(&__sF[1]), 0)) {
    return stdout;
  }
  if (__builtin_expect(address == reinterpret_cast<uintptr_t>(&__sF[2]), 0)) {
    return stderr;
  }
  return stream;
}

void* BionicFileArraySymbolAddress() noexcept;
void* BionicStdinSymbolAddress() noexcept;
void* BionicStdoutSymbolAddress() noexcept;
void* BionicStderrSymbolAddress() noexcept;

}  // namespace melon::compat

// FILE values returned by host fopen/fdopen pass through unchanged. Pointers
// into Bionic's ABI-sized __sF array are translated to the corresponding host
// standard stream at this single boundary.
extern "C" {

size_t melon_fwrite(const void* buffer, size_t size, size_t count,
                       FILE* stream);
size_t melon_fread(void* buffer, size_t size, size_t count, FILE* stream);
int melon_fflush(FILE* stream);
int melon_fclose(FILE* stream);
int melon_feof(FILE* stream);
int melon_ferror(FILE* stream);
void melon_clearerr(FILE* stream);
int melon_fileno(FILE* stream);
int melon_fseek(FILE* stream, long offset, int whence);
long melon_ftell(FILE* stream);
int melon_fseeko(FILE* stream, off_t offset, int whence);
off_t melon_ftello(FILE* stream);
char* melon_fgets(char* string, int count, FILE* stream);
int melon_fputc(int character, FILE* stream);
int melon_fputs(const char* string, FILE* stream);
int melon_getc(FILE* stream);
wint_t melon_fputwc(wchar_t character, FILE* stream);
int melon_setvbuf(FILE* stream, char* buffer, int mode, size_t size);
int melon_ungetc(int character, FILE* stream);
int melon_vfprintf(FILE* stream, const char* format, va_list arguments);
int melon_fprintf(FILE* stream, const char* format, ...);
int melon_vfscanf(FILE* stream, const char* format, va_list arguments);
int melon_fscanf(FILE* stream, const char* format, ...);
size_t melon___fread_chk(void* buffer, size_t buffer_size, size_t size,
                            size_t count, FILE* stream);
size_t melon___fwrite_chk(const void* buffer, size_t buffer_size,
                             size_t size, size_t count, FILE* stream);

}  // extern "C"

#endif  // MELON_COMPAT_BIONIC_STDIO_RUNTIME_H_
