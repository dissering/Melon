/* Copyright (c) 2014, Linaro Limited
   All rights reserved.

   Redistribution and use in source and binary forms, with or without
   modification, are permitted provided that the following conditions are met:
       * Redistributions of source code must retain the above copyright
         notice, this list of conditions and the following disclaimer.
       * Redistributions in binary form must reproduce the above copyright
         notice, this list of conditions and the following disclaimer in the
         documentation and/or other materials provided with the distribution.
       * Neither the name of the Linaro nor the
         names of its contributors may be used to endorse or promote products
         derived from this software without specific prior written permission.

   THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
   "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
   LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
   A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
   HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
   SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
   LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
   DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
   THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
   (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
   OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
*/


#include <private/bionic_asm.h>

#define REP8_01 0x0101010101010101
#define REP8_7f 0x7f7f7f7f7f7f7f7f
#define REP8_80 0x8080808080808080

#define src1		x0
#define src2		x1
#define limit		x2
#define result		x0

#define data1		x3
#define data1w		w3
#define data2		x4
#define data2w		w4
#define has_nul		x5
#define diff		x6
#define syndrome	x7
#define tmp1		x8
#define tmp2		x9
#define tmp3		x10
#define zeroones	x11
#define pos		x12
#define limit_wd	x13
#define mask		x14
#define endloop		x15
#define count		mask

	.text
	.p2align 6
	.rep 7
	nop
	.endr
ENTRY(strncmp_default)
	cbz	limit, .Lret0
	eor	tmp1, src1, src2
	mov	zeroones, #REP8_01
	tst	tmp1, #7
	and	count, src1, #7
	b.ne	.Lmisaligned8
	cbnz	count, .Lmutual_align
	sub	limit_wd, limit, #1
	lsr	limit_wd, limit_wd, #3

.Lloop_aligned:
	ldr	data1, [src1], #8
	ldr	data2, [src2], #8
.Lstart_realigned:
	subs	limit_wd, limit_wd, #1
	sub	tmp1, data1, zeroones
	orr	tmp2, data1, #REP8_7f
	eor	diff, data1, data2
	csinv	endloop, diff, xzr, pl
	bics	has_nul, tmp1, tmp2
	ccmp	endloop, #0, #0, eq
	b.eq	.Lloop_aligned

	tbz	limit_wd, #63, .Lnot_limit

	ands	limit, limit, #7
	b.eq	.Lnot_limit

	lsl	limit, limit, #3
	mov	mask, #~0
#ifdef __AARCH64EB__
	lsr	mask, mask, limit
#else
	lsl	mask, mask, limit
#endif
	bic	data1, data1, mask
	bic	data2, data2, mask

	orr	has_nul, has_nul, mask

.Lnot_limit:
	orr	syndrome, diff, has_nul

#ifndef	__AARCH64EB__
	rev	syndrome, syndrome
	rev	data1, data1
	clz	pos, syndrome
	rev	data2, data2
	lsl	data1, data1, pos
	lsl	data2, data2, pos
	lsr	data1, data1, #56
	sub	result, data1, data2, lsr #56
	ret
#else
	cbnz	has_nul, 1f
	cmp	data1, data2
	cset	result, ne
	cneg	result, result, lo
	ret
1:
	rev	tmp3, data1
	sub	tmp1, tmp3, zeroones
	orr	tmp2, tmp3, #REP8_7f
	bic	has_nul, tmp1, tmp2
	rev	has_nul, has_nul
	orr	syndrome, diff, has_nul
	clz	pos, syndrome
	lsl	data1, data1, pos
	lsl	data2, data2, pos
	lsr	data1, data1, #56
	sub	result, data1, data2, lsr #56
	ret
#endif

.Lmutual_align:
	bic	src1, src1, #7
	bic	src2, src2, #7
	ldr	data1, [src1], #8
	neg	tmp3, count, lsl #3
	ldr	data2, [src2], #8
	mov	tmp2, #~0
	sub	limit_wd, limit, #1
#ifdef __AARCH64EB__
	lsl	tmp2, tmp2, tmp3
#else
	lsr	tmp2, tmp2, tmp3
#endif
	and	tmp3, limit_wd, #7
	lsr	limit_wd, limit_wd, #3
	add	limit, limit, count
	add	tmp3, tmp3, count
	orr	data1, data1, tmp2
	orr	data2, data2, tmp2
	add	limit_wd, limit_wd, tmp3, lsr #3
	b	.Lstart_realigned

	.p2align 6
.Lmisaligned8:
	cmp	limit, #16
	b.hs	.Ltry_misaligned_words

.Lbyte_loop:
	ldrb	data1w, [src1], #1
	ldrb	data2w, [src2], #1
	subs	limit, limit, #1
	ccmp	data1w, #1, #0, hi
	ccmp	data1w, data2w, #0, cs
	b.eq	.Lbyte_loop
.Ldone:
	sub	result, data1, data2
	ret
.Ltry_misaligned_words:
	lsr	limit_wd, limit, #3
	cbz	count, .Ldo_misaligned

	neg	count, count
	and	count, count, #7
	sub	limit, limit, count
	lsr	limit_wd, limit, #3

.Lpage_end_loop:
	ldrb	data1w, [src1], #1
	ldrb	data2w, [src2], #1
	cmp	data1w, #1
	ccmp	data1w, data2w, #0, cs
	b.ne	.Ldone
	subs	count, count, #1
	b.hi	.Lpage_end_loop

.Ldo_misaligned:
	mov	count, #8
	subs	limit_wd, limit_wd, #1
	b.lo	.Ldone_loop
.Lloop_misaligned:
	and	tmp2, src2, #0xff8
	eor	tmp2, tmp2, #0xff8
	cbz	tmp2, .Lpage_end_loop

	ldr	data1, [src1], #8
	ldr	data2, [src2], #8
	sub	tmp1, data1, zeroones
	orr	tmp2, data1, #REP8_7f
	eor	diff, data1, data2
	bics	has_nul, tmp1, tmp2
	ccmp	diff, #0, #0, eq
	b.ne	.Lnot_limit
	subs	limit_wd, limit_wd, #1
	b.pl	.Lloop_misaligned

.Ldone_loop:
	and	limit, limit, #7
	cbz	limit, .Lnot_limit
	sub	src1, src1, 8
	sub	src2, src2, 8
	ldr	data1, [src1, limit]
	ldr	data2, [src2, limit]
	sub	tmp1, data1, zeroones
	orr	tmp2, data1, #REP8_7f
	eor	diff, data1, data2
	bics	has_nul, tmp1, tmp2
	ccmp	diff, #0, #0, eq
	b.ne	.Lnot_limit

.Lret0:
	mov	result, #0
	ret
END(strncmp_default)
