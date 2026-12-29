/* What libopus is built for: sound with floating point numbers, no choice of code while it
   runs, and none of its neural networks (deep PLC, OSCE, DRED), which are optional. */
#define OPUS_BUILD 1
#define USE_ALLOCA 1
#define HAVE_LRINT 1
#define HAVE_LRINTF 1
#define ENABLE_HARDENING 1
#define DISABLE_DEBUG_FLOAT 1
#define PACKAGE_VERSION "1.6.1"
