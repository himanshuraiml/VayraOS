`src/` is [rust_h265](https://github.com/roticv/rust_h265) 0.5.0 (MIT or Apache-2.0) as published on crates.io, except:

- `lib.rs` says `no_std`, and each file imports `std::prelude::v1::*`; `std` is the small package in `std/`, which has only one thread.
- The tests and `fuzzing.rs` are left out, as their films are not in the published package.
- `sps.rs` keeps which colours a film names (`Sps::colours`), which the original skips; `colours()` in `lib.rs` tells them.

Patents cover H.265: read `docs/CODECS.md` before giving away or selling a system that has it.
