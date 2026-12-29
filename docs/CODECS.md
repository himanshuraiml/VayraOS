# Codecs and patents

As of December 2026. This is what we found, not advice of a lawyer.

The licence of a program and patents are two things. All decoders here are free software (MIT or BSD), but
patents can still cover what they do, and whoever gives away or sells a system can owe money for that.

| Codec | Decoder | Patents |
| --- | --- | --- |
| AV1, VP8, VP9, Opus, Vorbis, FLAC | dav1d, libvpx, libopus, our own | Made to be free of royalties |
| H.264 | `rust_h264` | Pool of [Via LA](https://via-la.com/licensing-programs/avc-h-264/): the first 100,000 units a year cost nothing, then $0.20 each, above 5 million $0.10. The licence has to be signed even so |
| H.265 | `rust_h265` | Pool of [Access Advance](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf): for each device or copy; we saw no free amount. Others have patents outside of it |

- H.264: patents have run out in most countries, but [not yet in the United States, Brazil and
  Malaysia](https://meta.wikimedia.org/wiki/Have_the_patents_for_H.264_MPEG-4_AVC_expired_yet%3F). In the United States
  the last ones run out between 2027 and 2031; sources differ on which of them matter.
- What Cisco pays for OpenH264 counts [only for the file that Cisco itself hands
  out](https://www.openh264.org/faq.html), not for other decoders and not for one built from its source.
- H.265: patents run for many more years.

## Leaving them out

`VAYRA_WITHOUT` names what a build does not contain. The Browser then tells pages so, and they choose something else if they have it.

```sh
VAYRA_WITHOUT="h265" scripts/run.sh          # without H.265
VAYRA_WITHOUT="h264 h265" scripts/run.sh     # without both
```

Before a system is given to others: ask a lawyer, sign the licence for H.264, and leave out H.265 unless it is paid for.
