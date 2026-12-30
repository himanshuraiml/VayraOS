# Contributing to VayraOS

Bug reports, ideas, design, documentation and code are all welcome.

## Report a bug

Open an [issue](https://github.com/himanshuraiml/VayraOS/issues) with:

- what you did, what you expected, and what happened
- the version, and whether it ran in QEMU or on a computer (which model)
- a photo or the text on the serial console, if there was a crash

Look at [Known limits](docs/ROADMAP.md#known-limits) first: it may be known already.
For a security problem, please do not write the details in a public issue. Write to the address on the
[profile of the maintainer](https://github.com/himanshuraiml).

## Set up your computer

The scripts are made for macOS and were not tried elsewhere. On a Mac with an Apple processor the ARM version
runs at full speed; the PC version is emulated, which is slow.

1. Install the command line tools of Xcode (`xcode-select --install`), [Homebrew](https://brew.sh) and
   [rustup](https://rustup.rs).
2. Install the rest and get the code. `rustup` reads the version of Rust from `rust-toolchain.toml`.

```sh
brew install qemu openssl
git clone https://github.com/himanshuraiml/VayraOS.git
cd VayraOS
```

## Run it

```sh
scripts/run.sh                 # the laptop, in a window
LAYOUT=phone scripts/run.sh    # the phone; both can run at once and be paired
scripts/run_pc.sh stick        # an emulated PC that starts from the USB stick
scripts/run_pc.sh              # the same PC, from its drive after installing
scripts/stick.sh               # makes target/vayraos_stick.img for a real USB stick
```

Your files in the emulator are in `vayraos_data.img` (`vayraos_pc.img` for the PC). Git ignores them.

## Find your way

| Folder | What is in it |
| :--- | :--- |
| `kernel/`, `loader/`, `abi/` | The kernel, its start on PCs, and the system calls |
| `hal/` | Formats and logic that need no hardware, tested on your computer |
| `user/` | Servers, the desktop and all apps (`user/src/bin/`) |
| `web/`, `script/` | Pages and JavaScript of the Browser |
| `media/`, `video/`, `opus/`, `picture/`, `pdf/`, `archive/`, `rar/` | Kinds of files |
| `link/`, `vault/` | Sutra Link, and encryption |

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how it fits together, and
[docs/ROADMAP.md](docs/ROADMAP.md) what is done and what is next.

## Make a release

Only the owner of the signing key can do this: installed systems refuse updates signed by another.

```sh
scripts/release.py --new-key ~/keys/vayraos.pem    # once; prints the public key. Keep the file secret and backed up
export VAYRA_UPDATE_KEY=PUBLIC_KEY VAYRA_VERSION=0.2.0 VAYRA_NUMBER=2 VAYRA_WITHOUT="h264 h265"
scripts/stick.sh release                           # image, licences and checksums in target/publish
scripts/release.py --key ~/keys/vayraos.pem --kernel target/pc/x86_64-unknown-none/release/new_os_kernel \
    --number $VAYRA_NUMBER --version $VAYRA_VERSION --notes NOTES.txt \
    --out-manifest target/publish/vayraos-x86_64.manifest --out-image target/publish/vayraos-x86_64.image
(cd target/publish && shasum -a 256 vayraos-* THIRD-PARTY-NOTICES.txt > SHA256SUMS)
```

`VAYRA_NUMBER` must be higher than in every release before. Put all files of `target/publish` into a
GitHub release with the tag `v0.2.0`. Do not mark it as a pre-release: computers look for the latest
full release. If the key is lost, installed systems can no longer be updated.

## Send a change

1. For anything large, open an issue first, so that nobody works in vain.
2. Fork the repository and make a branch.
3. Keep the change small and about one thing. Write like the code around it: short comments that say why.
4. Add a test. What comes from outside (pages, files, the network) is never trusted: no panics, and limits on
   memory and time.
5. Run the tests:

```sh
cargo test                                     # logic, on your computer
python3 scripts/boot_test.py web-look files    # starts VayraOS in QEMU; names of the tests you need
python3 scripts/boot_test.py                   # all of them; starts many machines at once
MACHINE=pc python3 scripts/boot_test.py        # the version for Intel and AMD
```

6. Open a pull request that says what changes, why, and which tests you ran.

By sending a change you agree that it is given under the [Apache License 2.0](LICENSE), like the rest of VayraOS.

New parts of others need a free licence that allows this use (MIT, BSD, Apache 2.0 or similar). Name where they
come from and keep their licence file. For video formats, read [docs/CODECS.md](docs/CODECS.md) too.
