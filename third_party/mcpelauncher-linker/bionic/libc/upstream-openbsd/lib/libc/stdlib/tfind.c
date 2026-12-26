
#include <search.h>

typedef struct node_t
{
    char	  *key;
    struct node_t *llink, *rlink;
} node;

void *
tfind(const void *vkey, void * const *vrootp,
    int (*compar)(const void *, const void *))
{
    char *key = (char *)vkey;
    node **rootp = (node **)vrootp;

    if (rootp == (struct node_t **)0)
	return ((struct node_t *)0);
    while (*rootp != (struct node_t *)0) {
	int r;
	if ((r = (*compar)(key, (*rootp)->key)) == 0)
	    return (*rootp);
	rootp = (r < 0) ?
	    &(*rootp)->llink :
	    &(*rootp)->rlink;
    }
    return (node *)0;
}
