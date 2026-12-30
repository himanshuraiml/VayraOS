`vayra_pdf` reads PDF files and turns pages into `0xFFRRGGBB` pixels on a white background in `no_std` + `alloc` environments on one thread.

It uses the `hayro` 0.10 family (Apache-2.0 OR MIT). `hayro-syntax` 0.10.0 and `hayro-postscript` 0.2.0 come unchanged from crates.io (with `std` and `unsafe` off on `hayro-syntax`). Four crates are vendored here with minimal changes for `no_std` and single-threaded execution:

- `hayro/` (0.10.0) — see `hayro/README.md`
- `hayro-interpret/` (0.10.0) — see `hayro-interpret/README.md`
- `hayro-font/` (0.6.0) — see `hayro-font/README.md`
- `hayro-cmap/` (0.1.2) — see `hayro-cmap/README.md`

## Embedded fonts and CMaps

- Standard 14 font substitutes (feature `embed-fonts`, on by default): 14 `.pfb` files in `hayro-font/assets/`, **264,741 bytes** total. Extracted from PDFium (original Foxit Software Inc.); BSD-3-Clause license in `hayro-font/assets/LICENSE_FOXIT`.
- Predefined CJK CMaps (feature `embed-cmaps`, on by default): 61 CMaps compressed in `hayro-cmap/assets/cmaps.brotli`, **250,740 bytes**. From Adobe `cmap-resources`; BSD-3-Clause license in `hayro-cmap/assets/LICENSE.txt`.
- `DeviceCMYK` lookup table: `hayro-interpret/assets/cmyk.bin`, **19,683 bytes** (9^4 RGB table sampled from `CGATS001Compat-v2-micro.icc`; CC0-1.0 license in `hayro-interpret/assets/CGATS_LICENSE.txt`).

## Known limits

- Content streams, PostScript Type 4 functions, and deeply nested/huge vector paths or images are not bounded by an operation counter or wall-clock timer inside this crate; the isolated program must enforce a time limit.
- Non-sRGB ICC color profiles are not evaluated without `moxcms` and fall back to `/Alternate` or the matching device color space. `DeviceCMYK` interpolates `hayro-interpret/assets/cmyk.bin` (mean error 0.839, max 23 per channel vs `moxcms`), and `Lab` uses a direct CIE L*a*b*-to-sRGB conversion.
- Output pixel dimensions are capped at `u16::MAX` per side and `most_pixels` total pixels.
