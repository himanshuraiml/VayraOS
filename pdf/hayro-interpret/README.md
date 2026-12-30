Vendored from [hayro](https://github.com/LaurenzV/hayro) `0.10.0` on crates.io (Apache-2.0 OR MIT; see `LICENSE-APACHE` and `LICENSE-MIT`).

Changes from crates.io `hayro-interpret-0.10.0`:

- `Cargo.toml`: pinned exact versions of the crates that belong together (common ones keep normal requirements); pointed `hayro-cmap` and `hayro-font` to `../hayro-cmap` and `../hayro-font`; disabled `std` and `unsafe` features on `hayro-syntax` (kept `images`); removed `moxcms`; enabled `libm` on `kurbo`; added `hashbrown = "0.15.5"` and `libm = "0.2.16"`.
- `src/lib.rs`: added `#![no_std]` and `extern crate alloc;`; defined `FxHashMap` via `hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>`.
- `src/cache.rs`: replaced `Arc<Mutex<CacheMap>>` with single-threaded `Rc<RefCell<CacheMap>>` and dropped `Send + Sync` bounds; switched `Entry` to `hashbrown::hash_map::Entry`.
- `src/ocg.rs`: replaced `std::collections::HashSet` with `hashbrown::HashSet<_, rustc_hash::FxBuildHasher>`.
- `src/color/icc.rs`: removed `moxcms`; kept the `sRGB` marker check and return `None` for other profiles so callers fall back to `/Alternate` or device color spaces.
- `src/color/device_cmyk.rs`: replaced the `moxcms` ICC transform with integer quadrilinear interpolation over `assets/cmyk.bin` (19,683 bytes, sampled at 9 steps per channel from the original `CGATS001Compat-v2-micro.icc` via `moxcms`; white pinned to `FFFFFF`).
- Removed unused `assets/CGATS001Compat-v2-micro.icc` and `assets/LAB.icc`; kept `assets/CGATS_LICENSE.txt` and updated `assets/README.md`.
- `src/color/lab.rs`: replaced the `moxcms` ICC transform with a direct CIE L*a*b* -> XYZ -> sRGB conversion using `libm`.
- `src/color/mod.rs`: switched `U8Lookup` from `Arc<OnceLock<_>>` to `Rc<OnceCell<_>>`.
- `src/function/mod.rs`: switched `TransferFunction::samples` from `Arc<OnceLock<_>>` to `Rc<OnceCell<_>>` and `std::array::from_fn` to `core::array::from_fn`.
- `src/x_object/decode/mask.rs`: replaced `LazyLock<Box<[u64; 256]>>` with a `const` `BILEVEL_MASK_LUT` array.
- `src/types.rs`: replaced `BezPath::to_svg()` (requires `std` in `kurbo`) in `ClipPath::cache_key` with direct hashing of `PathEl` elements via `SipHasher13`.
- Remaining files in `src/`: switched `std::` imports to `core::`/`alloc::`, `rustc_hash::FxHashMap` to `crate::FxHashMap`, and float math methods (`powf`, `powi`, `sqrt`, `sin`, `cos`, `atan2`, `floor`, `ceil`, `trunc`, `log2`, `ln`, `log10`, `fabsf`, `hypot`) to `libm`.
- Removed `examples/`, `Cargo.lock`, `Cargo.toml.orig`, and `.cargo_vcs_info.json`.
