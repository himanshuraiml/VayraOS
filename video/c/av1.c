/* Between dav1d and `src/lib.rs`. */
#include "dav1d/dav1d.h"
#include "movie.h"
#include "errno.h"

/* `most`: pixels of a picture. Null if there is no memory. */
Dav1dContext *va_open(unsigned most) {
    Dav1dSettings s;
    Dav1dContext *c = 0;
    dav1d_default_settings(&s);
    s.n_threads = 1;
    s.max_frame_delay = 1;
    s.frame_size_limit = most;
    s.all_layers = 0;
    s.logger.callback = 0;
    return dav1d_open(&c, &s) ? 0 : c;
}

void va_close(Dav1dContext *c) { dav1d_close(&c); }
void va_flush(Dav1dContext *c) { dav1d_flush(c); }

struct va_movie { Dav1dData data; Dav1dPicture picture; };

/* What was not decoded yet, and the last picture. */
struct va_movie *va_new(void) { return calloc(1, sizeof(struct va_movie)); }

void va_drop(struct va_movie *m) {
    dav1d_data_unref(&m->data);
    dav1d_picture_unref(&m->picture);
    free(m);
}

/* A packet, once `va_next` has nothing more. */
int va_put(struct va_movie *m, const uint8_t *packet, size_t len) {
    dav1d_data_unref(&m->data);
    if (!len) return 0;
    uint8_t *to = dav1d_data_create(&m->data, len);
    if (!to) return -1;
    memcpy(to, packet, len);
    return 0;
}

/* 1: a picture, that is right until the next call; 0: there is none yet; below 0: damaged. */
int va_next(Dav1dContext *c, struct va_movie *m, struct picture *to) {
    dav1d_picture_unref(&m->picture);
    if (m->data.sz) {
        int e = dav1d_send_data(c, &m->data);
        if (e && e != -EAGAIN) {
            dav1d_data_unref(&m->data);
            return -1;
        }
    }
    int e = dav1d_get_picture(c, &m->picture);
    if (e == -EAGAIN) return m->data.sz ? 2 : 0;
    if (e) return -1;
    const Dav1dPicture *p = &m->picture;
    to->width = p->p.w;
    to->height = p->p.h;
    to->depth = p->p.bpc;
    to->half_x = p->p.layout == DAV1D_PIXEL_LAYOUT_I420 || p->p.layout == DAV1D_PIXEL_LAYOUT_I422;
    to->half_y = p->p.layout == DAV1D_PIXEL_LAYOUT_I420;
    to->planes[0] = p->data[0];
    to->strides[0] = p->stride[0];
    for (int i = 1; i < 3; i++) {
        to->planes[i] = p->p.layout == DAV1D_PIXEL_LAYOUT_I400 ? 0 : p->data[i];
        to->strides[i] = p->stride[1];
    }
    to->matrix = p->seq_hdr->mtrx;
    to->full = p->seq_hdr->color_range;
    return 1;
}
