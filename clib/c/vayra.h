/* The little that the C code in VayraOS uses of a C library. Every file sees this first. Names get a prefix,
   so that they cannot be mixed up with those of other libraries. */
#pragma once
#include <float.h>
#include <limits.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef ptrdiff_t ssize_t;

/* Memory and text. The first four come with Rust. */
void *memcpy(void *, const void *, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
#define strlen vs_strlen
#define strcmp vs_strcmp
#define strncmp vs_strncmp
#define strchr vs_strchr
#define strrchr vs_strrchr
#define strstr vs_strstr
#define memchr vs_memchr
#define strtod vs_strtod
size_t strlen(const char *);
int strcmp(const char *, const char *);
int strncmp(const char *, const char *, size_t);
char *strchr(const char *, int);
char *strrchr(const char *, int);
char *strstr(const char *, const char *);
void *memchr(const void *, int, size_t);
double strtod(const char *, char **);

/* QuickJS gets its memory from its bridge, never from here. */
#ifdef VS_NO_MALLOC
#define malloc vs_no_malloc
#define calloc vs_no_calloc
#define realloc vs_no_realloc
#define free vs_no_free
#else
#define malloc vs_malloc
#define calloc vs_calloc
#define realloc vs_realloc
#define free vs_free
#endif
#define qsort vs_qsort
void qsort(void *, size_t, size_t, int (*)(const void *, const void *));
#define abort vs_abort
#define exit(n) vs_abort()
#define alloca __builtin_alloca
void *malloc(size_t);
void *calloc(size_t, size_t);
void *realloc(void *, size_t);
void free(void *);
_Noreturn void abort(void);

/* Output leads nowhere. */
typedef struct vs_file FILE;
#define stdout ((FILE *)0)
#define stderr ((FILE *)0)
#define snprintf vs_snprintf
#define vsnprintf vs_vsnprintf
#define printf(...) ((void)0)
#define fprintf(...) ((void)0)
#define putchar(c) ((void)0)
#define fputs(s, f) ((void)0)
#define fputc(c, f) ((void)0)
#define fwrite(p, s, n, f) ((size_t)(n))
#define fflush(f) ((void)0)
#define fopen(name, mode) ((FILE *)0)
#define fclose(f) ((void)0)
int snprintf(char *, size_t, const char *, ...) __attribute__((format(printf, 3, 4)));
int vsnprintf(char *, size_t, const char *, va_list);

/* Numbers. */
#define NAN __builtin_nanf("")
#define INFINITY __builtin_inff()
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define signbit(x) __builtin_signbit(x)
#define copysign(x, y) __builtin_copysign(x, y)
#define VS_MATH1(f) f(acos) f(acosh) f(asin) f(asinh) f(atan) f(atanh) f(cbrt) f(cos) f(cosh) f(exp) f(expm1) \
    f(log) f(log10) f(log1p) f(log2) f(sin) f(sinh) f(tan) f(tanh) f(fabs) f(floor) f(ceil) f(trunc) f(round) f(rint) f(sqrt)
#define VS_MATH2(f) f(atan2) f(fmod) f(hypot) f(pow)
#define VS_DECLARE1(n) double vs_##n(double);
#define VS_DECLARE2(n) double vs_##n(double, double);
VS_MATH1(VS_DECLARE1)
VS_MATH2(VS_DECLARE2)
double vs_scalbn(double, int);
double vs_frexp(double, int *);
double vs_modf(double, double *);
#define acos vs_acos
#define acosh vs_acosh
#define asin vs_asin
#define asinh vs_asinh
#define atan vs_atan
#define atanh vs_atanh
#define cbrt vs_cbrt
#define cos vs_cos
#define cosh vs_cosh
#define exp vs_exp
#define expm1 vs_expm1
#define log vs_log
#define log10 vs_log10
#define log1p vs_log1p
#define log2 vs_log2
#define sin vs_sin
#define sinh vs_sinh
#define tan vs_tan
#define tanh vs_tanh
#define fabs vs_fabs
#define floor vs_floor
#define ceil vs_ceil
#define trunc vs_trunc
#define round vs_round
#define rint vs_rint
#define sqrt vs_sqrt
#define atan2 vs_atan2
#define fmod vs_fmod
#define hypot vs_hypot
#define pow vs_pow
#define scalbn vs_scalbn
#define frexp vs_frexp
#define modf vs_modf
#define lrint(x) ((long)vs_rint(x))
#define abs(x) __builtin_abs(x)
#define labs(x) __builtin_labs(x)
#define llabs(x) __builtin_llabs(x)

#define PRId64 "lld"
#define PRIu64 "llu"
#define PRIx64 "llx"
#define PRId32 "d"
#define PRIu32 "u"
#define PRIx32 "x"

/* Only named, never called: clocks and random numbers come from elsewhere. */
typedef long time_t;
struct timeval { time_t tv_sec; long tv_usec; };
struct timespec { time_t tv_sec; long tv_nsec; };
struct tm { int tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year, tm_wday, tm_yday, tm_isdst; long tm_gmtoff; };
static inline int gettimeofday(struct timeval *t, void *zone) { t->tv_sec = t->tv_usec = 0; return 0; }
