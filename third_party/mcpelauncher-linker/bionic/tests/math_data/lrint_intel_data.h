/*
 * Copyright (C) 2016 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

static data_long_1_t<double> g_lrint_intel_data[] = {
  {
    (long int)0.0,
    -0x1.0p-1074
  },
  {
    (long int)0.0,
    -0.0
  },
  {
    (long int)0.0,
    0x1.0p-1074
  },
  {
    (long int)0.0,
    0x1.fffffffffffffp-2
  },
  {
    (long int)0.0,
    0x1.0p-1
  },
  {
    (long int)0x1.p0,
    0x1.0000000000001p-1
  },
  {
    (long int)0x1.p0,
    0x1.fffffffffffffp-1
  },
  {
    (long int)0x1.p0,
    0x1.0p0
  },
  {
    (long int)0x1.p0,
    0x1.0000000000001p0
  },
  {
    (long int)0x1.p0,
    0x1.7ffffffffffffp0
  },
  {
    (long int)0x1.p1,
    0x1.8p0
  },
  {
    (long int)0x1.p1,
    0x1.8000000000001p0
  },
  {
    (long int)0x1.p1,
    0x1.fffffffffffffp0
  },
  {
    (long int)0x1.p1,
    0x1.0p1
  },
  {
    (long int)0x1.p1,
    0x1.0000000000001p1
  },
  {
    (long int)0x1.p1,
    0x1.3ffffffffffffp1
  },
  {
    (long int)0x1.p1,
    0x1.4p1
  },
  {
    (long int)0x1.80p1,
    0x1.4000000000001p1
  },
  {
    (long int)0x1.90p6,
    0x1.8ffffffffffffp6
  },
  {
    (long int)0x1.90p6,
    0x1.9p6
  },
  {
    (long int)0x1.90p6,
    0x1.9000000000001p6
  },
  {
    (long int)0x1.90p6,
    0x1.91fffffffffffp6
  },
  {
    (long int)0x1.90p6,
    0x1.920p6
  },
  {
    (long int)0x1.94p6,
    0x1.9200000000001p6
  },
  {
    (long int)0x1.f4p9,
    0x1.f3fffffffffffp9
  },
  {
    (long int)0x1.f4p9,
    0x1.f40p9
  },
  {
    (long int)0x1.f4p9,
    0x1.f400000000001p9
  },
  {
    (long int)0x1.f4p9,
    0x1.f43ffffffffffp9
  },
  {
    (long int)0x1.f4p9,
    0x1.f44p9
  },
  {
    (long int)0x1.f480p9,
    0x1.f440000000001p9
  },
  {
    (long int)-0x1.p0,
    -0x1.0000000000001p-1
  },
  {
    (long int)0.0,
    -0x1.0p-1
  },
  {
    (long int)0.0,
    -0x1.fffffffffffffp-2
  },
  {
    (long int)-0x1.p0,
    -0x1.0000000000001p0
  },
  {
    (long int)-0x1.p0,
    -0x1.0p0
  },
  {
    (long int)-0x1.p0,
    -0x1.fffffffffffffp-1
  },
  {
    (long int)-0x1.p1,
    -0x1.8000000000001p0
  },
  {
    (long int)-0x1.p1,
    -0x1.8p0
  },
  {
    (long int)-0x1.p0,
    -0x1.7ffffffffffffp0
  },
  {
    (long int)-0x1.p1,
    -0x1.0000000000001p1
  },
  {
    (long int)-0x1.p1,
    -0x1.0p1
  },
  {
    (long int)-0x1.p1,
    -0x1.fffffffffffffp0
  },
  {
    (long int)-0x1.80p1,
    -0x1.4000000000001p1
  },
  {
    (long int)-0x1.p1,
    -0x1.4p1
  },
  {
    (long int)-0x1.p1,
    -0x1.3ffffffffffffp1
  },
  {
    (long int)-0x1.90p6,
    -0x1.9000000000001p6
  },
  {
    (long int)-0x1.90p6,
    -0x1.9p6
  },
  {
    (long int)-0x1.90p6,
    -0x1.8ffffffffffffp6
  },
  {
    (long int)-0x1.94p6,
    -0x1.9200000000001p6
  },
  {
    (long int)-0x1.90p6,
    -0x1.920p6
  },
  {
    (long int)-0x1.90p6,
    -0x1.91fffffffffffp6
  },
  {
    (long int)-0x1.f4p9,
    -0x1.f400000000001p9
  },
  {
    (long int)-0x1.f4p9,
    -0x1.f40p9
  },
  {
    (long int)-0x1.f4p9,
    -0x1.f3fffffffffffp9
  },
  {
    (long int)-0x1.f480p9,
    -0x1.f440000000001p9
  },
  {
    (long int)-0x1.f4p9,
    -0x1.f44p9
  },
  {
    (long int)-0x1.f4p9,
    -0x1.f43ffffffffffp9
  },
  {
    (long int)0x1.p30,
    0x1.fffffffffffffp29
  },
  {
    (long int)0x1.p30,
    0x1.0p30
  },
  {
    (long int)0x1.p30,
    0x1.0000000000001p30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff7ffffep30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff7fffffp30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff80p30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff800001p30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff800002p30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff9ffffep30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff9fffffp30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffffa0p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffa00001p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffa00002p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffbffffep30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffbfffffp30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc0p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc00001p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc00002p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffdffffep30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffdfffffp30
  },
  {
    (long int)0x1.ffffffe0p30,
    0x1.ffffffep30
  },
  {
    (long int)0x1.ffffffe4p30,
    0x1.ffffffe40p30
  },
  {
    (long int)0x1.ffffffe8p30,
    0x1.ffffffe80p30
  },
  {
    (long int)0x1.ffffffecp30,
    0x1.ffffffec0p30
  },
  {
    (long int)0x1.fffffff0p30,
    0x1.fffffffp30
  },
  {
    (long int)0x1.fffffff4p30,
    0x1.fffffff40p30
  },
  {
    (long int)0x1.fffffff8p30,
    0x1.fffffff80p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc0p30
  },
  {
    (long int)-0x1.p30,
    -0x1.0000000000001p30
  },
  {
    (long int)-0x1.p30,
    -0x1.0p30
  },
  {
    (long int)-0x1.p30,
    -0x1.fffffffffffffp29
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff800002p30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff800001p30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff80p30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff7fffffp30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff7ffffep30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffa00002p30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffa00001p30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffffa0p30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff9fffffp30
  },
  {
    (long int)-0x1.fffffff8p30,
    -0x1.fffffff9ffffep30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffc00002p30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffc00001p30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffc0p30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffbfffffp30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffbffffep30
  },
  {
    (long int)-0x1.p31,
    -0x1.fffffffe00002p30
  },
  {
    (long int)-0x1.p31,
    -0x1.fffffffe00001p30
  },
  {
    (long int)-0x1.p31,
    -0x1.fffffffe0p30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffdfffffp30
  },
  {
    (long int)-0x1.fffffffcp30,
    -0x1.fffffffdffffep30
  },
  {
    (long int)-0x1.p31,
    -0x1.0000000000002p31
  },
  {
    (long int)-0x1.p31,
    -0x1.0000000000001p31
  },
  {
    (long int)-0x1.p31,
    -0x1.0p31
  },
  {
    (long int)-0x1.p31,
    -0x1.fffffffffffffp30
  },
  {
    (long int)-0x1.p31,
    -0x1.ffffffffffffep30
  },
  {
    (long int)-0x1.p31,
    -0x1.000000010p31
  },
  {
    (long int)-0x1.p31,
    -0x1.00000000fffffp31
  },
  {
    (long int)-0x1.p31,
    -0x1.00000000ffffep31
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)-0x1.ffffffe0p30,
    -0x1.ffffffep30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffbfffffp30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc0p30
  },
  {
    (long int)0x1.fffffffcp30,
    0x1.fffffffc00001p30
  },
  {
    (long int)-0x1.p31,
    -0x1.0000000000001p31
  },
  {
    (long int)-0x1.p31,
    -0x1.0p31
  },
  {
    (long int)-0x1.p31,
    -0x1.fffffffffffffp30
  },
  {
    (long int)0x1.p2,
    0x1.fffffffffffffp1
  },
  {
    (long int)0x1.p2,
    0x1.0p2
  },
  {
    (long int)0x1.p2,
    0x1.0000000000001p2
  },
  {
    (long int)0x1.p3,
    0x1.fffffffffffffp2
  },
  {
    (long int)0x1.p3,
    0x1.0p3
  },
  {
    (long int)0x1.p3,
    0x1.0000000000001p3
  },
  {
    (long int)0x1.p4,
    0x1.fffffffffffffp3
  },
  {
    (long int)0x1.p4,
    0x1.0p4
  },
  {
    (long int)0x1.p4,
    0x1.0000000000001p4
  },
  {
    (long int)0x1.p5,
    0x1.fffffffffffffp4
  },
  {
    (long int)0x1.p5,
    0x1.0p5
  },
  {
    (long int)0x1.p5,
    0x1.0000000000001p5
  },
  {
    (long int)0x1.p6,
    0x1.fffffffffffffp5
  },
  {
    (long int)0x1.p6,
    0x1.0p6
  },
  {
    (long int)0x1.p6,
    0x1.0000000000001p6
  },
  {
    (long int)0x1.p7,
    0x1.fffffffffffffp6
  },
  {
    (long int)0x1.p7,
    0x1.0p7
  },
  {
    (long int)0x1.p7,
    0x1.0000000000001p7
  },
  {
    (long int)0x1.p8,
    0x1.fffffffffffffp7
  },
  {
    (long int)0x1.p8,
    0x1.0p8
  },
  {
    (long int)0x1.p8,
    0x1.0000000000001p8
  },
  {
    (long int)0x1.p9,
    0x1.fffffffffffffp8
  },
  {
    (long int)0x1.p9,
    0x1.0p9
  },
  {
    (long int)0x1.p9,
    0x1.0000000000001p9
  },
  {
    (long int)0x1.p10,
    0x1.fffffffffffffp9
  },
  {
    (long int)0x1.p10,
    0x1.0p10
  },
  {
    (long int)0x1.p10,
    0x1.0000000000001p10
  },
  {
    (long int)0x1.p11,
    0x1.fffffffffffffp10
  },
  {
    (long int)0x1.p11,
    0x1.0p11
  },
  {
    (long int)0x1.p11,
    0x1.0000000000001p11
  },
  {
    (long int)0x1.p12,
    0x1.fffffffffffffp11
  },
  {
    (long int)0x1.p12,
    0x1.0p12
  },
  {
    (long int)0x1.p12,
    0x1.0000000000001p12
  },
  {
    (long int)0x1.p2,
    0x1.1ffffffffffffp2
  },
  {
    (long int)0x1.p2,
    0x1.2p2
  },
  {
    (long int)0x1.40p2,
    0x1.2000000000001p2
  },
  {
    (long int)0x1.p3,
    0x1.0ffffffffffffp3
  },
  {
    (long int)0x1.p3,
    0x1.1p3
  },
  {
    (long int)0x1.20p3,
    0x1.1000000000001p3
  },
  {
    (long int)0x1.p4,
    0x1.07fffffffffffp4
  },
  {
    (long int)0x1.p4,
    0x1.080p4
  },
  {
    (long int)0x1.10p4,
    0x1.0800000000001p4
  },
  {
    (long int)0x1.p5,
    0x1.03fffffffffffp5
  },
  {
    (long int)0x1.p5,
    0x1.040p5
  },
  {
    (long int)0x1.08p5,
    0x1.0400000000001p5
  },
  {
    (long int)0x1.p6,
    0x1.01fffffffffffp6
  },
  {
    (long int)0x1.p6,
    0x1.020p6
  },
  {
    (long int)0x1.04p6,
    0x1.0200000000001p6
  },
  {
    (long int)0x1.p7,
    0x1.00fffffffffffp7
  },
  {
    (long int)0x1.p7,
    0x1.010p7
  },
  {
    (long int)0x1.02p7,
    0x1.0100000000001p7
  },
  {
    (long int)0x1.p8,
    0x1.007ffffffffffp8
  },
  {
    (long int)0x1.p8,
    0x1.008p8
  },
  {
    (long int)0x1.01p8,
    0x1.0080000000001p8
  },
  {
    (long int)0x1.p9,
    0x1.003ffffffffffp9
  },
  {
    (long int)0x1.p9,
    0x1.004p9
  },
  {
    (long int)0x1.0080p9,
    0x1.0040000000001p9
  },
  {
    (long int)0x1.p10,
    0x1.001ffffffffffp10
  },
  {
    (long int)0x1.p10,
    0x1.002p10
  },
  {
    (long int)0x1.0040p10,
    0x1.0020000000001p10
  },
  {
    (long int)0x1.0040p10,
    0x1.005ffffffffffp10
  },
  {
    (long int)0x1.0080p10,
    0x1.006p10
  },
  {
    (long int)0x1.0080p10,
    0x1.0060000000001p10
  },
  {
    (long int)0x1.p11,
    0x1.000ffffffffffp11
  },
  {
    (long int)0x1.p11,
    0x1.001p11
  },
  {
    (long int)0x1.0020p11,
    0x1.0010000000001p11
  },
  {
    (long int)0x1.p12,
    0x1.0007fffffffffp12
  },
  {
    (long int)0x1.p12,
    0x1.00080p12
  },
  {
    (long int)0x1.0010p12,
    0x1.0008000000001p12
  },
  {
    (long int)0x1.80p1,
    0x1.921fb54442d18p1
  },
  {
    (long int)-0x1.80p1,
    -0x1.921fb54442d18p1
  },
  {
    (long int)0x1.p1,
    0x1.921fb54442d18p0
  },
  {
    (long int)-0x1.p1,
    -0x1.921fb54442d18p0
  },
  {
    (long int)0x1.p0,
    0x1.0000000000001p0
  },
  {
    (long int)-0x1.p0,
    -0x1.0000000000001p0
  },
  {
    (long int)0x1.p0,
    0x1.0p0
  },
  {
    (long int)-0x1.p0,
    -0x1.0p0
  },
  {
    (long int)0x1.p0,
    0x1.fffffffffffffp-1
  },
  {
    (long int)-0x1.p0,
    -0x1.fffffffffffffp-1
  },
  {
    (long int)0x1.p0,
    0x1.921fb54442d18p-1
  },
  {
    (long int)-0x1.p0,
    -0x1.921fb54442d18p-1
  },
  {
    (long int)0.0,
    0x1.0000000000001p-1022
  },
  {
    (long int)0.0,
    -0x1.0000000000001p-1022
  },
  {
    (long int)0.0,
    0x1.0p-1022
  },
  {
    (long int)0.0,
    -0x1.0p-1022
  },
  {
    (long int)0.0,
    0x1.ffffffffffffep-1023
  },
  {
    (long int)0.0,
    -0x1.ffffffffffffep-1023
  },
  {
    (long int)0.0,
    0x1.ffffffffffffcp-1023
  },
  {
    (long int)0.0,
    -0x1.ffffffffffffcp-1023
  },
  {
    (long int)0.0,
    0x1.0p-1073
  },
  {
    (long int)0.0,
    -0x1.0p-1073
  },
  {
    (long int)0.0,
    0x1.0p-1074
  },
  {
    (long int)0.0,
    -0x1.0p-1074
  },
  {
    (long int)0.0,
    0.0
  },
  {
    (long int)0.0,
    -0.0
  },
  {
    (long int)0x1.p1,
    0x1.8p0
  },
  {
    (long int)-0x1.p1,
    -0x1.8p0
  },
  {
    (long int)0x1.p1,
    0x1.4p1
  },
  {
    (long int)-0x1.p1,
    -0x1.4p1
  },
  {
    (long int)0.0,
    0x1.fffffp-2
  },
  {
    (long int)0.0,
    0x1.0p-1
  },
  {
    (long int)0x1.p0,
    0x1.00001p-1
  },
  {
    (long int)0.0,
    -0x1.fffffp-2
  },
  {
    (long int)0.0,
    -0x1.0p-1
  },
  {
    (long int)-0x1.p0,
    -0x1.00001p-1
  },
  {
    (long int)0x1.p1,
    0x1.80001p0
  },
  {
    (long int)0x1.p0,
    0x1.7ffffp0
  },
  {
    (long int)-0x1.p1,
    -0x1.80001p0
  },
  {
    (long int)-0x1.p0,
    -0x1.7ffffp0
  }
};