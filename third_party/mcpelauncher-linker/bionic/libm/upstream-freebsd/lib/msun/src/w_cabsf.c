
#ifndef lint
static const char rcsid[] =
  "$FreeBSD$";
#endif

#include <complex.h>
#include <math.h>
#include "math_private.h"

float
cabsf(z)
	float complex z;
{

	return hypotf(crealf(z), cimagf(z));
}
