#pragma once
#include "vayra.h"

typedef uint64_t jmp_buf[22];
#define setjmp vs_setjmp
#define longjmp vs_longjmp
int setjmp(jmp_buf) __attribute__((returns_twice));
_Noreturn void longjmp(jmp_buf, int);
