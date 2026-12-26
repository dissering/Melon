/*
 * ====================================================
 * Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
 *
 * Developed at SunPro, a Sun Microsystems, Inc. business.
 * Permission to use, copy, modify, and distribute this
 * software is freely granted, provided that this notice
 * is preserved.
 * ====================================================
 */

#include <sys/cdefs.h>
__FBSDID("$FreeBSD$");


#include <float.h>

#include "math.h"
#include "math_private.h"

static const double
one =  1.00000000000000000000e+00,
ln2 =  6.93147180559945286227e-01,
huge=  1.00000000000000000000e+300;

double
asinh(double x)
{
	double t,w;
	int32_t hx,ix;
	GET_HIGH_WORD(hx,x);
	ix = hx&0x7fffffff;
	if(ix>=0x7ff00000) return x+x;
	if(ix< 0x3e300000) {
	    if(huge+x>one) return x;
	}
	if(ix>0x41b00000) {
	    w = __ieee754_log(fabs(x))+ln2;
	} else if (ix>0x40000000) {
	    t = fabs(x);
	    w = __ieee754_log(2.0*t+one/(__ieee754_sqrt(x*x+one)+t));
	} else {
	    t = x*x;
	    w =log1p(fabs(x)+t/(one+__ieee754_sqrt(one+t)));
	}
	if(hx>0) return w; else return -w;
}

#if LDBL_MANT_DIG == 53
__weak_reference(asinh, asinhl);
#endif
