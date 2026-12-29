/* Between libvpx and `src/lib.rs`. */
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"
#include "movie.h"

struct vv_movie { vpx_codec_ctx_t codec; vpx_codec_iface_t *kind; vpx_codec_iter_t at; unsigned most; };

/* `kind`: 8 or 9. `most`: pixels of a picture. Null if there is no memory. */
struct vv_movie *vv_open(int kind, unsigned most) {
    struct vv_movie *m = calloc(1, sizeof *m);
    if (!m) return 0;
    vpx_codec_dec_cfg_t how = {1, 0, 0};
    m->kind = kind == 8 ? vpx_codec_vp8_dx() : vpx_codec_vp9_dx();
    m->most = most;
    if (vpx_codec_dec_init(&m->codec, m->kind, &how, 0)) { free(m); return 0; }
    return m;
}

void vv_close(struct vv_movie *m) {
    vpx_codec_destroy(&m->codec);
    free(m);
}

int vv_put(struct vv_movie *m, const uint8_t *packet, size_t len) {
    vpx_codec_stream_info_t info = {.sz = sizeof info};
    m->at = 0;
    if (!len || len > UINT_MAX) return -1;
    if (!vpx_codec_peek_stream_info(m->kind, packet, (unsigned)len, &info) && (uint64_t)info.w * info.h > m->most) return -1;
    return vpx_codec_decode(&m->codec, packet, (unsigned)len, 0, 0) ? -1 : 0;
}

/* 1: a picture, that is right until the next packet; 0: there is none; below 0: not supported. */
int vv_next(struct vv_movie *m, struct picture *to) {
    const vpx_image_t *p = vpx_codec_get_frame(&m->codec, &m->at);
    if (!p) return 0;
    if (p->fmt & VPX_IMG_FMT_HIGHBITDEPTH || !(p->fmt & VPX_IMG_FMT_PLANAR)) return -1;
    to->width = p->d_w;
    to->height = p->d_h;
    to->depth = 8;
    to->half_x = p->x_chroma_shift;
    to->half_y = p->y_chroma_shift;
    for (int i = 0; i < 3; i++) {
        to->planes[i] = p->planes[i];
        to->strides[i] = p->stride[i];
    }
    /* The numbers of H.273 for those of VP9. */
    static const int matrix[8] = {2, 5, 1, 6, 7, 9, 2, 0};
    to->matrix = matrix[p->cs & 7];
    to->full = p->range == VPX_CR_FULL_RANGE;
    return 1;
}
