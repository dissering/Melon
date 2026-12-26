

#include "private.h"

static double
dminus(double x)
{
  return -x;
}

double ATTRIBUTE_CONST
difftime(time_t time1, time_t time0)
{
	if (sizeof (time_t) < sizeof (double)) {
	  double t1 = time1, t0 = time0;
	  return t1 - t0;
	}

	if (!TYPE_SIGNED(time_t))
	  return time0 <= time1 ? time1 - time0 : dminus(time0 - time1);

	if (sizeof (time_t) <= sizeof (uintmax_t)) {
	  uintmax_t t1 = time1, t0 = time0;
	  return time0 <= time1 ? t1 - t0 : dminus(t0 - t1);
	}

	if ((time1 < 0) == (time0 < 0))
	  return time1 - time0;

	{
	  long double t1 = time1, t0 = time0;
	  return t1 - t0;
	}
}
