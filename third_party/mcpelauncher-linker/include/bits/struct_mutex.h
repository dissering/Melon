
#ifdef __unused
#define __unused_defined __unused
#undef __unused
#endif

#include_next <bits/struct_mutex.h>

#ifdef __unused_defined
#define __unused __attribute__((__unused__))
#endif