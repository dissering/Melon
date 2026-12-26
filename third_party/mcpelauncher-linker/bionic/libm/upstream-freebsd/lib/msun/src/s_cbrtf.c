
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

static const unsigned
	B1 = 709958130,
	B2 = 642849266;

float
cbrtf(float x)
{
	double r,T;
	float t;
	int32_t hx;
	u_int32_t sign;
	u_int32_t high;

	GET_FLOAT_WORD(hx,x);
	sign=hx&0x80000000;
	hx  ^=sign;
	if(hx>=0x7f800000) return(x+x);

	if(hx<0x00800000) {
	    if(hx==0)
		return(x);
	    SET_FLOAT_WORD(t,0x4b800000);
	    t*=x;
	    GET_FLOAT_WORD(high,t);
	    SET_FLOAT_WORD(t,sign|((high&0x7fffffff)/3+B2));
	} else
	    SET_FLOAT_WORD(t,sign|(hx/3+B1));

	T=t;
	r=T*T*T;
	T=T*((double)x+x+r)/(x+r+r);

	r=T*T*T;
	T=T*((double)x+x+r)/(x+r+r);

	return(T);
}
