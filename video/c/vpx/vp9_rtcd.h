/* Made by `scripts/vpx_headers.py`. */
#pragma once
#include "vpx/vpx_integer.h"
#include "vp9/common/vp9_common.h"
#include "vp9/common/vp9_enums.h"
#include "vp9/common/vp9_filter.h"
struct macroblockd; struct macroblock; struct vp9_sad_table; struct search_site_config; struct mv; union int_mv; struct yv12_buffer_config;

void vp9_iht4x4_16_add_c(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#if HAVE_NEON
void vp9_iht4x4_16_add_neon(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#define vp9_iht4x4_16_add vp9_iht4x4_16_add_neon
#else
#define vp9_iht4x4_16_add vp9_iht4x4_16_add_c
#endif
void vp9_iht8x8_64_add_c(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#if HAVE_NEON
void vp9_iht8x8_64_add_neon(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#define vp9_iht8x8_64_add vp9_iht8x8_64_add_neon
#else
#define vp9_iht8x8_64_add vp9_iht8x8_64_add_c
#endif
void vp9_iht16x16_256_add_c(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#if HAVE_NEON
void vp9_iht16x16_256_add_neon(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);
#define vp9_iht16x16_256_add vp9_iht16x16_256_add_neon
#else
#define vp9_iht16x16_256_add vp9_iht16x16_256_add_c
#endif
static inline void vp9_rtcd(void) {}
