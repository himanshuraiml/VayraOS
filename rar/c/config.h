/* What libarchive's own `config.h` would say, for the few files of it that are used here. */
#pragma once
#include "vayra.h"

#define HAVE_INTTYPES_H 1
#define HAVE_STDINT_H 1
#define HAVE_ERRNO_H 1
#define HAVE_LIMITS_H 1
#define HAVE_STDLIB_H 1
#define HAVE_STRING_H 1
#define HAVE_TIME_H 1
#define HAVE_WCHAR_H 1
#define HAVE_DECL_SIZE_MAX 1
#define HAVE_DECL_UINT32_MAX 1
#define HAVE_DECL_INT32_MAX 1
#define HAVE_DECL_INT32_MIN 1
#define HAVE_DECL_UINT64_MAX 1
#define HAVE_DECL_INT64_MAX 1
#define HAVE_DECL_INT64_MIN 1
#define HAVE_DECL_UINTMAX_MAX 1
#define HAVE_DECL_INTMAX_MAX 1
#define HAVE_DECL_INTMAX_MIN 1

#define ENOMEM 12
#define EINVAL 22

enum { SEEK_SET, SEEK_CUR, SEEK_END };
enum { S_IRUSR = 0400, S_IWUSR = 0200, S_IXUSR = 0100, S_IRGRP = 040, S_IXGRP = 010, S_IROTH = 04, S_IXOTH = 01 };
/* Set by nothing here. */
#define errno 0

typedef int64_t off_t;
typedef uint64_t dev_t;
typedef uint32_t mode_t;
struct stat { int64_t st_size; };

/* The times of files are not used, but 0 would mean that there is none. */
static inline time_t mktime(struct tm *t) { (void)t; return 1; }
static struct tm vr_no_time;
static inline struct tm *localtime(const time_t *t) { (void)t; vr_no_time = (struct tm){0}; return &vr_no_time; }
