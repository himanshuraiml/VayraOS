Vendored from [hayro](https://github.com/LaurenzV/hayro) `0.1.2` on crates.io (Apache-2.0 OR MIT; see `LICENSE-APACHE` and `LICENSE-MIT`).

The 61 predefined CMaps in `assets/cmaps.brotli` (250,740 bytes) come from Adobe `cmap-resources` under the BSD-3-Clause license in `assets/LICENSE.txt`.

Changes from crates.io `hayro-cmap-0.1.2`:

- `Cargo.toml`: pinned exact versions of the crates that belong together (common ones keep normal requirements); changed `embed-cmaps` from `["std", "dep:brotli"]` to `["dep:brotli-decompressor", "dep:once_cell"]` (`default-features = false`, with `once_cell` features `["alloc", "race"]`).
- `src/bcmap/embedded.rs`: replaced `std::sync::LazyLock` with `once_cell::race::OnceBox` and `brotli::BrotliDecompress` with `brotli_decompressor::BrotliDecompressCustomIo` using small heap-backed `VecAlloc`/`SliceReader`/`VecWriter` adapters (keeps `#![forbid(unsafe_code)]` and avoids large stack buffers).
- `src/bcmap/mod.rs`: called `embedded::bundle()` instead of referencing the `BUNDLE` static.
- Removed `Cargo.lock`, `Cargo.toml.orig`, and `.cargo_vcs_info.json`.
