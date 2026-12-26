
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

#include "math.h"
#include "math_private.h"

static const volatile float tiny = 1.0e-30;
static const float one=1.0, two=2.0, huge = 1.0e30;

float
tanhf(float x)
{
	float t,z;
	int32_t jx,ix;

	GET_FLOAT_WORD(jx,x);
	ix = jx&0x7fffffff;

	if(ix>=0x7f800000) {
	    if (jx>=0) return one/x+one;
	    else       return one/x-one;
	}

	if (ix < 0x41100000) {
	    if (ix<0x39800000) {
		if(huge+x>one) return x;
	    }
	    if (ix>=0x3f800000) {
		t = expm1f(two*fabsf(x));
		z = one - two/(t+two);
	    } else {
	        t = expm1f(-two*fabsf(x));
	        z= -t/(t+two);
	    }
	} else {
	    z = one - tiny;
	}
	return (jx>=0)? z: -z;
}
