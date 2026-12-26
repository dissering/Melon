/*-
 * ====================================================
 * Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
 *
 * Developed at SunPro, a Sun Microsystems, Inc. business.
 * Permission to use, copy, modify, and distribute this
 * software is freely granted, provided that this notice
 * is preserved.
 * ====================================================
 *
 * k_sinf.c and k_cosf.c merged by Steven G. Kargl.
 */

#include <sys/cdefs.h>
__FBSDID("$FreeBSD: head/lib/msun/src/k_sincosf.h 319047 2017-05-28 06:13:38Z mmel $");

static const double
S1 = -0x15555554cbac77.0p-55,
S2 =  0x111110896efbb2.0p-59,
S3 = -0x1a00f9e2cae774.0p-65,
S4 =  0x16cd878c3b46a7.0p-71;

static const double
C0  = -0x1ffffffd0c5e81.0p-54,
C1  =  0x155553e1053a42.0p-57,
C2  = -0x16c087e80f1e27.0p-62,
C3  =  0x199342e0ee5069.0p-68;

static inline void
__kernel_sincosdf(double x, float *sn, float *cs)
{
	double r, s, w, z;

	z = x * x;
	w = z * z;
	r = S3 + z * S4;
	s = z * x;
	*sn = (x + s * (S1 + z * S2)) + s * w * r;
	r = C2 + z * C3;
	*cs = ((1 + z * C0) + w * C1) + (w * z) * r;
}
