#pragma once
#include "vayra.h"

/* No function here sets it. */
static int vs_errno __attribute__((unused));
#define errno vs_errno
#define EPERM 1
#define ENOENT 2
#define EIO 5
#define EAGAIN 11
#define ENOMEM 12
#define EINVAL 22
#define ERANGE 34
#define ENOSYS 38
#define ENOPROTOOPT 92
