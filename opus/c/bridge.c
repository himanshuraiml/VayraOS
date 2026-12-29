/* Between libopus and `src/lib.rs`. */
#include "opus_multistream.h"

OpusMSDecoder *vo_open(int channels, int streams, int coupled, const unsigned char *mapping, int gain) {
    int error = 0;
    OpusMSDecoder *d = opus_multistream_decoder_create(48000, channels, streams, coupled, mapping, &error);
    if (error || !d) return 0;
    opus_multistream_decoder_ctl(d, OPUS_SET_GAIN(gain));
    return d;
}

void vo_close(OpusMSDecoder *d) { opus_multistream_decoder_destroy(d); }
void vo_restart(OpusMSDecoder *d) { opus_multistream_decoder_ctl(d, OPUS_RESET_STATE); }

int vo_read(OpusMSDecoder *d, const unsigned char *packet, int len, opus_int16 *out, int most) {
    return opus_multistream_decode(d, packet, len, out, most, 0);
}
