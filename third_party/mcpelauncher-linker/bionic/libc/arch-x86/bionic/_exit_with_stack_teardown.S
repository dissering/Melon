#include <private/bionic_asm.h>

ENTRY_PRIVATE(_exit_with_stack_teardown)
  mov 4(%esp), %ebx
  mov 8(%esp), %ecx
  mov $__NR_munmap, %eax
  int $0x80

  mov $0, %ebx
  movl $__NR_exit, %eax
  int $0x80
END(_exit_with_stack_teardown)
