`cmyk.bin` (19,683 bytes) is a 9x9x9x9 RGB lookup table sampled from the original
`CGATS001Compat-v2-micro.icc` profile (Compact ICC Profiles, CC0-1.0, see
`CGATS_LICENSE.txt`) using `moxcms` (`TransformOptions::default()`, `Layout::Rgba` to
`Layout::Rgb`) with entry `[0, 0, 0, 0]` pinned to `FFFFFF`. It was generated on the
host from a temporary crate under `target/` at grid points `round(i * 255 / 8)` for
`i` in `0..=8`.

Compared against `moxcms` on 10,000 random CMYK colours: mean channel difference 0.839,
largest channel difference 23. Primary colours match exactly: white `FFFFFF`, cyan
`00AEEF`, magenta `EC008C`, yellow `FFF200`, black `231F20`.
