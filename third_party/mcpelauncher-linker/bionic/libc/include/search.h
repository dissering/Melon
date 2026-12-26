
#pragma once


#include <sys/cdefs.h>
#include <sys/types.h>

typedef enum {
  FIND,
  ENTER
} ACTION;

typedef struct entry {
  char* key;
  void* data;
} ENTRY;

typedef enum {
  preorder,
  postorder,
  endorder,
  leaf
} VISIT;

#if defined(__USE_BSD) || defined(__USE_GNU)
struct hsearch_data {
  struct __hsearch* __hsearch;
};
#endif

__BEGIN_DECLS

void insque(void* __element, void* __previous) __INTRODUCED_IN(21);

void remque(void* __element) __INTRODUCED_IN(21);

int hcreate(size_t __n) __INTRODUCED_IN(28);

void hdestroy(void) __INTRODUCED_IN(28);

ENTRY* hsearch(ENTRY __entry, ACTION __action) __INTRODUCED_IN(28);

#if defined(__USE_BSD) || defined(__USE_GNU)

int hcreate_r(size_t __n, struct hsearch_data* __table) __INTRODUCED_IN(28);

void hdestroy_r(struct hsearch_data* __table) __INTRODUCED_IN(28);

int hsearch_r(ENTRY __entry, ACTION __action, ENTRY** __result, struct hsearch_data* __table) __INTRODUCED_IN(28);

#endif

void* lfind(const void* __key, const void* __array, size_t* __count, size_t __size, int (*__comparator)(const void*, const void*)) __INTRODUCED_IN(21);

void* lsearch(const void* __key, void* __array, size_t* __count, size_t __size, int (*__comparator)(const void*, const void*)) __INTRODUCED_IN(21);

void* tdelete(const void* __key, void** __root_ptr, int (*__comparator)(const void*, const void*));

void tdestroy(void* __root, void (*__free_fn)(void*));

void* tfind(const void* __key, void* const* __root_ptr, int (*__comparator)(const void*, const void*));

void* tsearch(const void* __key, void** __root_ptr, int (*__comparator)(const void*, const void*));

void twalk(const void* __root, void (*__visitor)(const void*, VISIT, int)) __INTRODUCED_IN(21);

__END_DECLS
