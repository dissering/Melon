
#include <private/bionic_asm.h>

ENTRY(memcmp_generic)
	pushl	%edi
	pushl	%esi
	movl	12(%esp),%edi
	movl	16(%esp),%esi
	cld

	movl	20(%esp),%ecx
	shrl	$2,%ecx
	repe
	cmpsl
	jne	L5

	movl	20(%esp),%ecx
	andl	$3,%ecx
	repe
	cmpsb
	jne	L6

	xorl	%eax,%eax
	popl	%esi
	popl	%edi
	ret

L5:	movl	$4,%ecx
	subl	%ecx,%edi
	subl	%ecx,%esi
	repe
	cmpsb
L6:	movzbl  -1(%edi),%eax
	movzbl	-1(%esi),%edx
	subl	%edx,%eax
	popl	%esi
	popl	%edi
	ret
END(memcmp_generic)
