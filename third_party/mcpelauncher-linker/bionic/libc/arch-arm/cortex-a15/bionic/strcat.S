/*
 * Copyright (C) 2013 The Android Open Source Project
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 *  * Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 *  * Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in
 *    the documentation and/or other materials provided with the
 *    distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 * "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 * LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
 * FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
 * COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,
 * INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING,
 * BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS
 * OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED
 * AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
 * OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT
 * OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */
/*
 * Copyright (c) 2013 ARM Ltd
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 * 3. The name of the company may not be used to endorse or promote
 *    products derived from this software without specific prior written
 *    permission.
 *
 * THIS SOFTWARE IS PROVIDED BY ARM LTD ``AS IS'' AND ANY EXPRESS OR IMPLIED
 * WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
 * MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
 * IN NO EVENT SHALL ARM LTD BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
 * SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
 * TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
 * PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
 * LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
 * NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
 * SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 */

#include <private/bionic_asm.h>

    .syntax unified

    .thumb
    .thumb_func

    .macro m_push
    push    {r0, r4, r5, lr}
    .endm

    .macro m_pop
    pop     {r0, r4, r5, pc}
    .endm

    .macro m_scan_byte
    ldrb    r3, [r0]
    cbz     r3, .L_strcat_r0_scan_done
    add     r0, #1
    .endm

    .macro m_copy_byte reg, cmd, label
    ldrb    \reg, [r1], #1
    strb    \reg, [r0], #1
    \cmd    \reg, \label
    .endm

ENTRY(strcat_a15)
    ldrb    r2, [r1]
    pld     [r1, #0]
    cbnz    r2, .L_strcat_continue
    bx      lr

.L_strcat_continue:
    m_push
    m_scan_byte
    m_scan_byte
    m_scan_byte
    m_scan_byte

    ands    r3, r0, #7
    beq     .L_strcat_mainloop

    rsb     r3, r3, #8
    lsls    ip, r3, #31
    beq     .L_strcat_align_to_32

    ldrb    r5, [r0]
    cbz     r5, .L_strcat_r0_scan_done
    add     r0, r0, #1

.L_strcat_align_to_32:
    bcc     .L_strcat_align_to_64

    ldrb    r2, [r0]
    cbz     r2, .L_strcat_r0_scan_done
    add     r0, r0, #1
    ldrb    r4, [r0]
    cbz     r4, .L_strcat_r0_scan_done
    add     r0, r0, #1

.L_strcat_align_to_64:
    tst     r3, #4
    beq     .L_strcat_mainloop
    ldr     r3, [r0], #4

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcat_zero_in_second_register
    b       .L_strcat_mainloop

.L_strcat_r0_scan_done:
    m_copy_byte reg=r2, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r3, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r4, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r5, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r2, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r3, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r4, cmd=cbz, label=.L_strcpy_finish
    m_copy_byte reg=r5, cmd=cbnz, label=.L_strcpy_continue

.L_strcpy_finish:
    m_pop

.L_strcpy_continue:
    ands    r3, r0, #7
    beq     .L_strcpy_check_src_align

    rsb     r3, r3, #8
    lsls    ip, r3, #31
    beq     .L_strcpy_align_to_32

    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete

.L_strcpy_align_to_32:
    bcc     .L_strcpy_align_to_64

    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete
    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete

.L_strcpy_align_to_64:
    tst     r3, #4
    beq     .L_strcpy_check_src_align
    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete
    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete
    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete
    ldrb    r2, [r1], #1
    strb    r2, [r0], #1
    cbz     r2, .L_strcpy_complete

.L_strcpy_check_src_align:
    ands    r3, r1, #7
    bne     .L_strcpy_unaligned_copy

    .p2align 2
.L_strcpy_mainloop:
    ldrd    r2, r3, [r1], #8

    pld     [r1, #64]

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_mainloop

.L_strcpy_complete:
    m_pop

.L_strcpy_zero_in_first_register:
    lsls    lr, ip, #17
    bne     .L_strcpy_copy1byte
    bcs     .L_strcpy_copy2bytes
    lsls    ip, ip, #1
    bne     .L_strcpy_copy3bytes

.L_strcpy_copy4bytes:
    str     r2, [r0]
    m_pop

.L_strcpy_copy1byte:
    strb    r2, [r0]
    m_pop

.L_strcpy_copy2bytes:
    strh    r2, [r0]
    m_pop

.L_strcpy_copy3bytes:
    strh    r2, [r0], #2
    lsr     r2, #16
    strb    r2, [r0]
    m_pop

.L_strcpy_zero_in_second_register:
    lsls    lr, ip, #17
    bne     .L_strcpy_copy5bytes
    bcs     .L_strcpy_copy6bytes
    lsls    ip, ip, #1
    bne     .L_strcpy_copy7bytes

    strd    r2, r3, [r0]
    m_pop

.L_strcpy_copy5bytes:
    str     r2, [r0], #4
    strb    r3, [r0]
    m_pop

.L_strcpy_copy6bytes:
    str     r2, [r0], #4
    strh    r3, [r0]
    m_pop

.L_strcpy_copy7bytes:
    str     r2, [r0], #4
    strh    r3, [r0], #2
    lsr     r3, #16
    strb    r3, [r0]
    m_pop

.L_strcpy_unaligned_copy:
    tbb     [pc, r3]
.L_strcpy_unaligned_branchtable:
    .byte 0
    .byte ((.L_strcpy_unalign7 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign6 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign5 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign4 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign3 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign2 - .L_strcpy_unaligned_branchtable)/2)
    .byte ((.L_strcpy_unalign1 - .L_strcpy_unaligned_branchtable)/2)

    .p2align 2
.L_strcpy_unalign7:
    ldr     r2, [r1], #4

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    ldrb    r3, [r1]
    cbz     r3, .L_strcpy_unalign7_copy5bytes
    ldrb    r4, [r1, #1]
    cbz     r4, .L_strcpy_unalign7_copy6bytes
    ldrb    r5, [r1, #2]
    cbz     r5, .L_strcpy_unalign7_copy7bytes

    ldr     r3, [r1], #4
    pld     [r1, #64]

    lsrs    ip, r3, #24
    strd    r2, r3, [r0], #8
    beq     .L_strcpy_unalign_return
    b       .L_strcpy_unalign7

.L_strcpy_unalign7_copy5bytes:
    str     r2, [r0], #4
    strb    r3, [r0]
.L_strcpy_unalign_return:
    m_pop

.L_strcpy_unalign7_copy6bytes:
    str     r2, [r0], #4
    strb    r3, [r0], #1
    strb    r4, [r0], #1
    m_pop

.L_strcpy_unalign7_copy7bytes:
    str     r2, [r0], #4
    strb    r3, [r0], #1
    strb    r4, [r0], #1
    strb    r5, [r0], #1
    m_pop

    .p2align 2
.L_strcpy_unalign6:
    ldr     r2, [r1], #4

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    ldrb    r4, [r1]
    cbz     r4, .L_strcpy_unalign_copy5bytes
    ldrb    r5, [r1, #1]
    cbz     r5, .L_strcpy_unalign_copy6bytes

    ldr     r3, [r1], #4
    pld     [r1, #64]

    tst     r3, #0xff0000
    beq     .L_strcpy_copy7bytes
    lsrs    ip, r3, #24
    strd    r2, r3, [r0], #8
    beq     .L_strcpy_unalign_return
    b       .L_strcpy_unalign6

    .p2align 2
.L_strcpy_unalign5:
    ldr     r2, [r1], #4

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    ldrb    r4, [r1]
    cbz     r4, .L_strcpy_unalign_copy5bytes

    ldr     r3, [r1], #4

    pld     [r1, #64]

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_unalign5

.L_strcpy_unalign_copy5bytes:
    str     r2, [r0], #4
    strb    r4, [r0]
    m_pop

.L_strcpy_unalign_copy6bytes:
    str     r2, [r0], #4
    strb    r4, [r0], #1
    strb    r5, [r0]
    m_pop

    .p2align 2
.L_strcpy_unalign4:
    ldr     r2, [r1], #4

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    ldr     r3, [r1], #4
    pld     [r1, #64]

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_unalign4

    .p2align 2
.L_strcpy_unalign3:
    ldrb    r2, [r1]
    cbz     r2, .L_strcpy_unalign3_copy1byte
    ldrb    r3, [r1, #1]
    cbz     r3, .L_strcpy_unalign3_copy2bytes
    ldrb    r4, [r1, #2]
    cbz     r4, .L_strcpy_unalign3_copy3bytes

    ldr     r2, [r1], #4
    ldr     r3, [r1], #4

    pld     [r1, #64]

    lsrs    lr, r2, #24
    beq     .L_strcpy_copy4bytes

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_unalign3

.L_strcpy_unalign3_copy1byte:
    strb    r2, [r0]
    m_pop

.L_strcpy_unalign3_copy2bytes:
    strb    r2, [r0], #1
    strb    r3, [r0]
    m_pop

.L_strcpy_unalign3_copy3bytes:
    strb    r2, [r0], #1
    strb    r3, [r0], #1
    strb    r4, [r0]
    m_pop

    .p2align 2
.L_strcpy_unalign2:
    ldrb    r2, [r1]
    cbz     r2, .L_strcpy_unalign_copy1byte
    ldrb    r4, [r1, #1]
    cbz     r4, .L_strcpy_unalign_copy2bytes

    ldr     r2, [r1], #4
    ldr     r3, [r1], #4
    pld     [r1, #64]

    tst     r2, #0xff0000
    beq     .L_strcpy_copy3bytes
    lsrs    ip, r2, #24
    beq     .L_strcpy_copy4bytes

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_unalign2

    .p2align 2
.L_strcpy_unalign1:
    ldrb    r2, [r1]
    cbz     r2, .L_strcpy_unalign_copy1byte

    ldr     r2, [r1], #4
    ldr     r3, [r1], #4

    pld     [r1, #64]

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_first_register

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcpy_zero_in_second_register

    strd    r2, r3, [r0], #8
    b       .L_strcpy_unalign1

.L_strcpy_unalign_copy1byte:
    strb    r2, [r0]
    m_pop

.L_strcpy_unalign_copy2bytes:
    strb    r2, [r0], #1
    strb    r4, [r0]
    m_pop

    .p2align 2
.L_strcat_mainloop:
    ldrd    r2, r3, [r0], #8

    pld     [r0, #64]

    sub     ip, r2, #0x01010101
    bic     ip, ip, r2
    ands    ip, ip, #0x80808080
    bne     .L_strcat_zero_in_first_register

    sub     ip, r3, #0x01010101
    bic     ip, ip, r3
    ands    ip, ip, #0x80808080
    bne     .L_strcat_zero_in_second_register
    b       .L_strcat_mainloop

.L_strcat_zero_in_first_register:
    pld     [r1, #0]
    lsls    lr, ip, #17
    bne     .L_strcat_sub8
    bcs     .L_strcat_sub7
    lsls    ip, ip, #1
    bne     .L_strcat_sub6

    sub     r0, r0, #5
    b       .L_strcat_r0_scan_done

.L_strcat_sub8:
    sub     r0, r0, #8
    b       .L_strcat_r0_scan_done

.L_strcat_sub7:
    sub     r0, r0, #7
    b       .L_strcat_r0_scan_done

.L_strcat_sub6:
    sub     r0, r0, #6
    b       .L_strcat_r0_scan_done

.L_strcat_zero_in_second_register:
    pld     [r1, #0]
    lsls    lr, ip, #17
    bne     .L_strcat_sub4
    bcs     .L_strcat_sub3
    lsls    ip, ip, #1
    bne     .L_strcat_sub2

    sub     r0, r0, #1
    b       .L_strcat_r0_scan_done

.L_strcat_sub4:
    sub     r0, r0, #4
    b       .L_strcat_r0_scan_done

.L_strcat_sub3:
    sub     r0, r0, #3
    b       .L_strcat_r0_scan_done

.L_strcat_sub2:
    sub     r0, r0, #2
    b       .L_strcat_r0_scan_done
END(strcat_a15)
