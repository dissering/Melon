#include <dlfcn.h>
extern "C" void *dlopen_b() {
  static int dummy = 0;

  void *handle = dlopen("libtest_dt_runpath_x.so", RTLD_NOW);
  if (handle != nullptr) {
    dummy++;
    return handle;
  }
  return nullptr;
}
