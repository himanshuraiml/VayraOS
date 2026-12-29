/* The functions of `vayra.h` that are not in Rust (see `src/lib.rs`). */
#include "vayra.h"

size_t strlen(const char *s) { size_t n = 0; while (s[n]) n++; return n; }

int strncmp(const char *a, const char *b, size_t n) {
    for (; n; a++, b++, n--) {
        if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
    }
    return 0;
}

int strcmp(const char *a, const char *b) { return strncmp(a, b, SIZE_MAX); }

char *strchr(const char *s, int c) {
    for (;; s++) {
        if (*s == (char)c) return (char *)s;
        if (!*s) return 0;
    }
}

char *strrchr(const char *s, int c) {
    const char *found = 0;
    for (;; s++) {
        if (*s == (char)c) found = s;
        if (!*s) return (char *)found;
    }
}

char *strstr(const char *s, const char *what) {
    size_t n = strlen(what);
    for (; *s || !n; s++) {
        if (!strncmp(s, what, n)) return (char *)s;
    }
    return 0;
}

void *memchr(const void *s, int c, size_t n) {
    for (const unsigned char *p = s; n; p++, n--) {
        if (*p == (unsigned char)c) return (void *)p;
    }
    return 0;
}

double fabs(double x) { return __builtin_fabs(x); }
double floor(double x) { return __builtin_floor(x); }
double ceil(double x) { return __builtin_ceil(x); }
double trunc(double x) { return __builtin_trunc(x); }
double round(double x) { return __builtin_round(x); }
double rint(double x) { return __builtin_rint(x); }
double sqrt(double x) { return __builtin_sqrt(x); }

/* Text with numbers in it, for messages. */

struct out { char *to; size_t size, len; };

static void put(struct out *o, char c) {
    if (o->len + 1 < o->size) o->to[o->len] = c;
    o->len++;
}

static void put_text(struct out *o, const char *s, size_t n, int width, bool left, char fill) {
    int gap = width > 0 && (size_t)width > n ? width - (int)n : 0;
    if (!left) while (gap-- > 0) put(o, fill);
    for (size_t i = 0; i < n; i++) put(o, s[i]);
    if (left) while (gap-- > 0) put(o, ' ');
}

int vsnprintf(char *to, size_t size, const char *f, va_list args) {
    struct out o = {to, size, 0};
    for (; *f; f++) {
        if (*f != '%') { put(&o, *f); continue; }
        bool left = false, zero = false, plus = false;
        for (f++;; f++) {
            if (*f == '-') left = true;
            else if (*f == '0') zero = true;
            else if (*f == '+') plus = true;
            else if (*f != ' ' && *f != '#') break;
        }
        int width = 0, precision = -1, size_of = 0;
        if (*f == '*') { width = va_arg(args, int); f++; if (width < 0) { left = true; width = -width; } }
        else while (*f >= '0' && *f <= '9' && width < 10000) width = width * 10 + *f++ - '0';
        if (*f == '.') {
            precision = 0;
            if (*++f == '*') { precision = va_arg(args, int); f++; }
            else while (*f >= '0' && *f <= '9' && precision < 10000) precision = precision * 10 + *f++ - '0';
        }
        for (; *f == 'l' || *f == 'z' || *f == 'j' || *f == 't' || *f == 'h'; f++) if (*f != 'h') size_of = 1;
        char digits[32];
        int at = sizeof digits;
        switch (*f) {
        case 'c': digits[0] = (char)va_arg(args, int); put_text(&o, digits, 1, width, left, ' '); break;
        case 's': {
            const char *s = va_arg(args, const char *);
            size_t n = 0;
            if (!s) s = "(null)";
            while ((precision < 0 || n < (size_t)precision) && s[n]) n++;
            put_text(&o, s, n, width, left, ' ');
            break;
        }
        case 'd': case 'i': case 'u': case 'x': case 'X': case 'o': case 'p': {
            bool minus = false;
            unsigned long long v;
            unsigned base = *f == 'x' || *f == 'X' || *f == 'p' ? 16 : *f == 'o' ? 8 : 10;
            if (*f == 'd' || *f == 'i') {
                long long n = size_of ? va_arg(args, long long) : va_arg(args, int);
                minus = n < 0;
                v = minus ? 0ull - (unsigned long long)n : (unsigned long long)n;
            } else v = size_of || *f == 'p' ? va_arg(args, unsigned long long) : va_arg(args, unsigned);
            int count = 0;
            for (; v || !count; v /= base, count++) digits[--at] = (*f == 'X' ? "0123456789ABCDEF" : "0123456789abcdef")[v % base];
            while (count < precision && at > 1) { digits[--at] = '0'; count++; }
            if (zero && !left && precision < 0) while (count + (minus || plus) < width && at > 1) { digits[--at] = '0'; count++; }
            if (minus) digits[--at] = '-';
            else if (plus) digits[--at] = '+';
            put_text(&o, digits + at, sizeof digits - at, width, left, ' ');
            break;
        }
        case 'e': case 'f': case 'g': (void)va_arg(args, double); put(&o, '?'); break;
        case '%': put(&o, '%'); break;
        case 0: f--; break;
        default: put(&o, *f);
        }
    }
    if (size) to[o.len < size ? o.len : size - 1] = 0;
    return (int)o.len;
}

int snprintf(char *to, size_t size, const char *f, ...) {
    va_list args;
    va_start(args, f);
    int n = vsnprintf(to, size, f, args);
    va_end(args);
    return n;
}

static void swap(char *a, char *b, size_t size) {
    for (; size; size--, a++, b++) { char c = *a; *a = *b; *b = c; }
}

/* By heap: it needs no memory and never takes long. */
void qsort(void *all, size_t count, size_t size, int (*compare)(const void *, const void *)) {
    char *base = all;
    size_t start = count / 2, end = count;
    while (end > 1) {
        if (start) start--;
        else swap(base, base + --end * size, size);
        for (size_t i = start, child; (child = 2 * i + 1) < end; i = child) {
            if (child + 1 < end && compare(base + child * size, base + (child + 1) * size) < 0) child++;
            if (compare(base + i * size, base + child * size) >= 0) break;
            swap(base + i * size, base + child * size, size);
        }
    }
}
