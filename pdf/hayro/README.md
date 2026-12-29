Vendored from [hayro](https://github.com/LaurenzV/hayro) `0.10.0` on crates.io (Apache-2.0 OR MIT; see `LICENSE-APACHE` and `LICENSE-MIT`).

Changes from crates.io `hayro-0.10.0`:

- `Cargo.toml`: pinned exact versions of the crates that belong together (common ones keep normal requirements); pointed `hayro-interpret` to `../hayro-interpret`; disabled default features on dependencies; enabled `libm` on `ab_glyph_rasterizer`, `fearless_simd`, `kurbo`, and `vello_cpu`; removed `pic-scale` and `vello_cpu/png`; bumped `fearless_simd` to `=1.1.0` and `kurbo` to `=0.13.1` to match `vello_cpu` `0.4.0`; added `hashbrown = "0.15.5"` and `libm = "0.2.16"`.
- `src/lib.rs`: added `#![no_std]` and `extern crate alloc;`; defined `FxHashMap` via `hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>`; switched `std::` imports to `core::`/`alloc::`; replaced `Level::new()` with `Level::try_detect().unwrap_or_else(Level::baseline)`; removed `scaler: Scaler` from `GlobalState`.
- `src/image.rs`: replaced `pic-scale` with a small separable Hermite resampler (`resample_hermite`, non-negative weights); switched `std::` imports to `alloc::`; switched `f32::ceil`/`f64::ceil` to `libm`.
- `src/glyph.rs`, `src/glyph_cache.rs`, `src/mask.rs`, `src/paint.rs`, `src/path.rs`, `src/tiling.rs`: switched `std::` imports to `core::`/`alloc::`, `FxHashMap` to `crate::FxHashMap`, and float rounding/floor/ceil/hypot calls to `libm`.
- Removed `examples/`, `Cargo.lock`, `Cargo.toml.orig`, and `.cargo_vcs_info.json`.
