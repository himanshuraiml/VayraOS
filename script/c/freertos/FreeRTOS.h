/* The engine is built as for a system without threads and C library. What it would want of
   that system is never used: memory and clock come from the bridge. */
#pragma once
#include "vayra.h"
typedef struct { int xOverflowCount; unsigned xTimeOnEntering; } TimeOut_t;
typedef unsigned UBaseType_t;
#define portMAX_DELAY 0xFFFFFFFFu
#define configTICK_RATE_HZ 1000
#define vTaskSetTimeOutState(t) (*(t) = (TimeOut_t){0, 0})
#define pvPortMalloc(n) ((void)(n), (void *)0)
#define vPortFree(p) ((void)(p))
