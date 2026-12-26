
/*-
 * Copyright (c) 2004-2005 David Schultz <das (at) FreeBSD.ORG>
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
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

#include <fenv.h>

#define	__INITIAL_NPXCW__	0x037f
#define __INITIAL_MXCSR__ 	0x1f80
#define __INITIAL_MXCSR_MASK__	0xffbf

#define SSE_MASK_SHIFT 7

#define X87_ROUND_MASK  (FE_TONEAREST | FE_DOWNWARD | FE_UPWARD | FE_TOWARDZERO)
#define SSE_ROUND_SHIFT 3

const fenv_t __fe_dfl_env = {
  {
    0xffff0000 | __INITIAL_NPXCW__,
    0xffff0000,
    0xffffffff,
    {
      0x00000000,
      0x00000000,
      0x00000000,
      0xffff0000
    }
  },
  __INITIAL_MXCSR__
};


int
feclearexcept(int excepts)
{
  fenv_t fenv;
  unsigned int mxcsr;

  excepts &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstenv %0" : "=m" (fenv));

  fenv.__x87.__status &= ~excepts;

  __asm__ __volatile__ ("fldenv %0" : : "m" (fenv));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));
  mxcsr &= ~excepts;
  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (0);
}

int
fegetexceptflag(fexcept_t *flagp, int excepts)
{
  unsigned short status;
  unsigned int mxcsr;

  excepts &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstsw %0" : "=am" (status));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));

  *flagp = (status | mxcsr) & excepts;

  return (0);
}

int
feraiseexcept(int excepts)
{
  excepts &= FE_ALL_EXCEPT;

  fesetexceptflag((fexcept_t *)&excepts, excepts);
  __asm__ __volatile__ ("fwait");

  return (0);
}

int
fesetexceptflag(const fexcept_t *flagp, int excepts)
{
  fenv_t fenv;
  unsigned int mxcsr;

  excepts &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstenv %0" : "=m" (fenv));

  fenv.__x87.__status &= ~excepts;
  fenv.__x87.__status |= *flagp & excepts;

  __asm__ __volatile__ ("fldenv %0" : : "m" (fenv));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));
  mxcsr &= ~excepts;
  mxcsr |= *flagp & excepts;
  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (0);
}

int
fetestexcept(int excepts)
{
  unsigned short status;
  unsigned int mxcsr;

  excepts &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstsw %0" : "=am" (status));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));

  return ((status | mxcsr) & excepts);
}

int
fegetround(void)
{
  unsigned short control;

  __asm__ __volatile__ ("fnstcw %0" : "=m" (control));

  return (control & X87_ROUND_MASK);
}

int
fesetround(int round)
{
  unsigned short control;
  unsigned int mxcsr;

  if (round & ~X87_ROUND_MASK)
    return (-1);

  __asm__ __volatile__ ("fnstcw %0" : "=m" (control));

  control &= ~X87_ROUND_MASK;
  control |= round;

  __asm__ __volatile__ ("fldcw %0" : : "m" (control));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));
  mxcsr &= ~(X87_ROUND_MASK << SSE_ROUND_SHIFT);
  mxcsr |= round << SSE_ROUND_SHIFT;
  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (0);
}

int
fegetenv(fenv_t *envp)
{
  __asm__ __volatile__ ("fnstenv %0" : "=m" (*envp));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (envp->__mxcsr));

  __asm__ __volatile__ ("fldcw %0" : : "m" (envp->__x87.__control));

  return (0);
}

int
feholdexcept(fenv_t *envp)
{
  unsigned int mxcsr;

  __asm__ __volatile__ ("fnstenv %0" : "=m" (*envp));

  __asm__ __volatile__ ("fnclex");

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (envp->__mxcsr));

  mxcsr = envp->__mxcsr;
  mxcsr &= ~FE_ALL_EXCEPT;

  mxcsr |= FE_ALL_EXCEPT << SSE_MASK_SHIFT;

  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (0);
}

int
fesetenv(const fenv_t *envp)
{
  __asm__ __volatile__ ("fldenv %0" : : "m" (*envp));

  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (envp->__mxcsr));

  return (0);
}

int
feupdateenv(const fenv_t *envp)
{
  unsigned short status;
  unsigned int mxcsr;

  __asm__ __volatile__ ("fnstsw %0" : "=am" (status));

  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));

  fesetenv(envp);

  feraiseexcept(status | mxcsr);

  return (0);
}

int
feenableexcept(int mask)
{
  unsigned int mxcsr, omask;
  unsigned short control;

  mask &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstcw %0" : "=m" (control));
  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));

  omask = ~(control | (mxcsr >> SSE_MASK_SHIFT)) & FE_ALL_EXCEPT;
  control &= ~mask;
  __asm__ __volatile__ ("fldcw %0" : : "m" (control));

  mxcsr &= ~(mask << SSE_MASK_SHIFT);
  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (omask);
}

int
fedisableexcept(int mask)
{
  unsigned int mxcsr, omask;
  unsigned short control;

  mask &= FE_ALL_EXCEPT;

  __asm__ __volatile__ ("fnstcw %0" : "=m" (control));
  __asm__ __volatile__ ("stmxcsr %0" : "=m" (mxcsr));

  omask = ~(control | (mxcsr >> SSE_MASK_SHIFT)) & FE_ALL_EXCEPT;
  control |= mask;
  __asm__ __volatile__ ("fldcw %0" : : "m" (control));

  mxcsr |= mask << SSE_MASK_SHIFT;
  __asm__ __volatile__ ("ldmxcsr %0" : : "m" (mxcsr));

  return (omask);
}

int
fegetexcept(void)
{
  unsigned short control;

  __asm__ __volatile__ ("fnstcw %0" : "=m" (control));

  return (~control & FE_ALL_EXCEPT);
}
