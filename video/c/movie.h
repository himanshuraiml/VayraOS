#pragma once
#include "vayra.h"

/* As in `Raw` in `src/lib.rs`. */
struct picture {
    const void *planes[3];
    ptrdiff_t strides[3];
    int32_t width, height;
    /* Bits of a value: 8, or up to 12 in two bytes. */
    int32_t depth;
    /* There are half as many colours as pixels. */
    int32_t half_x, half_y;
    /* As in H.273: how colours are made of it. */
    int32_t matrix;
    int32_t full;
};
