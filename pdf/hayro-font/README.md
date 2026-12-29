Vendored from [hayro](https://github.com/LaurenzV/hayro) `0.6.0` on crates.io (Apache-2.0 OR MIT; see `LICENSE-APACHE` and `LICENSE-MIT`).

The 14 embedded `.pfb` substitute fonts in `assets/` (264,741 bytes total) were extracted from PDFium (original copyright Foxit Software Inc.) under the BSD-3-Clause license in `assets/LICENSE_FOXIT`.

Changes from crates.io `hayro-font-0.6.0`:

- `Cargo.toml`: pinned exact versions of the crates that belong together (common ones keep normal requirements); pointed `hayro-cmap` to `../hayro-cmap`; disabled `std` on `hayro-syntax`, `bitflags`, `kurbo`, `rustc-hash`, `siphasher`, and `skrifa`; enabled `libm` on `kurbo` and `skrifa`; bumped `kurbo` to `=0.13.1`; added `hashbrown = "0.15.5"` and `libm = "0.2.16"`.
- `src/lib.rs`: added `#![no_std]` and `extern crate alloc;`; defined `FxHashMap` via `hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>`.
- `src/cid.rs`, `src/outline.rs`, `src/program/mod.rs`, `src/standard_font.rs`, `src/true_type.rs`, `src/type1.rs`, `src/type3.rs`, `src/util.rs`: switched `std::` imports to `core::`/`alloc::`, `rustc_hash::FxHashMap` to `crate::FxHashMap`, and `f32::round` in `program/mod.rs` to `libm::roundf`.
- Removed `Cargo.lock`, `Cargo.toml.orig`, and `.cargo_vcs_info.json`.
- `src/true_type.rs`: `read_widths` fills no more than 256 missing widths, whatever `/FirstChar` says.
