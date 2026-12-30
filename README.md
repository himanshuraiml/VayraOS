<div align="center">

<img src="design/vayraos-logo.svg" alt="VayraOS Logo" width="220" />

# VayraOS

### *Light. Connected. Local-First.*

**One native operating system built from scratch for both laptops and phones.**

[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](#)
[![Architecture](https://img.shields.io/badge/arch-x86__64%20%7C%20ARM64-blue.svg)](#)
[![Status](https://img.shields.io/badge/status-active%20development-brightgreen.svg)](#current-progress--future-milestones)
[![Contributions Welcome](https://img.shields.io/badge/contributions-welcome-purple.svg)](#join-us--contribute)

</div>

---

## Why This Project Exists

Modern operating systems have grown heavy, fragmented, and increasingly cloud-dependent. Laptops and phones live in separate worlds — forcing users to rely on third-party clouds just to move a file, continue reading a page, or keep their workspace in sync.

**VayraOS** started with a simple question:

> *What if a single, lightweight operating system felt just as natural on a laptop as on a phone — kept your data yours by default, stayed fast on modest hardware, and let your devices work together directly without a middleman?*

We're building it from the ground up in Rust to explore what a calm, fast, privacy-respecting, and genuinely connected OS can look like when designed from a clean slate.

---

## Our Goal

Our goal is to create an everyday operating system that is:

- **Light** — Fast to boot, gentle on memory and battery, and free of unnecessary bloat.
- **Connected** — Seamless, encrypted device-to-device continuity between your phone and laptop (*Sutra Link*) with no cloud required.
- **Local-First** — Your files, settings, and privacy stay on your hardware by default, protected by real encryption and strict app isolation.
- **One System, Every Screen** — A single native experience that adapts cleanly from a phone screen to a full laptop desktop.
- **Open & Understandable** — Small enough that curious developers can read, learn from, and meaningfully shape how it works.

---

## Screenshots

### Desktop
![VayraOS Desktop](docs/screenshots/desktop.png)

### File Manager (Multi-Tab)
![VayraOS File Manager](docs/screenshots/files.png)

### Terminal
![VayraOS Terminal](docs/screenshots/terminal.png)

---

## Current Progress & Future Milestones

VayraOS is actively developed and already boots to a working desktop and phone layout in QEMU, with real storage, networking, security, apps, media, and device-to-device linking.

| Milestone | Focus | Status |
| :--- | :--- | :--- |
| **Core Kernel & Multitasking** | Isolated apps, memory protection, multi-core support, IPC | Done |
| **Crash-Safe Storage & Shell** | Copy-on-write filesystem, power-cut safety, interactive shell | Done |
| **Desktop & Native Apps** | Window manager, laptop & phone layouts, Files, Editor, Terminal, Settings, Pictures, Archive, Music, Videos, PDF | Done |
| **Networking & Security** | Encrypted storage, login lock, app permissions, HTTPS | Done |
| **Sutra Link** | Secure pairing, file sharing, shared clipboard, continue-on-other-device | Done |
| **Browser & Media** | Native web browser, sound, JavaScript support, tabs & sleeping pages | In Progress |
| **App Ecosystem & Polish** | Richer web parity, better media/script support, mobile UX, multi-language input | Upcoming |
| **Real Hardware & Product** | Intel/AMD PCs with UEFI, USB stick to try or install, first-start setup, signed updates over the internet (done in QEMU); real laptops, crash reports, app installer (next) | In Progress |

For a more detailed view of what's completed and what's ahead, see [docs/ROADMAP.md](docs/ROADMAP.md).

---

## Install VayraOS

> **This is an early version.** It has been tested in emulated PCs, not yet on a real laptop. Use a spare computer without files that you need, and keep backups.

### What you need

| | |
| :--- | :--- |
| **Processor** | Intel or AMD, 64 bits |
| **Firmware** | UEFI, with *Secure Boot* turned off |
| **Drive** | SATA, in AHCI mode, 1 GB or more. **NVMe drives do not work yet** |
| **Network** | An Intel network card and a cable. **Wi-Fi does not work yet** |
| **USB stick** | 1 GB or more. Everything on it is erased |

### 1. Get the image

Download the USB image (`.img.gz`) from [Releases](https://github.com/himanshuraiml/VayraOS/releases) and compare its SHA-256 checksum with the one on that page:

```sh
shasum -a 256 FILE.img.gz            # macOS, Linux
certutil -hashfile FILE.img.gz SHA256   # Windows
```

If there is no release yet, make the image yourself: `scripts/stick.sh` (see [CONTRIBUTING.md](CONTRIBUTING.md)).

### 2. Write it to a USB stick

Open the image with [balenaEtcher](https://etcher.balena.io), choose the stick, and write it. Check twice that it is the right drive.

### 3. Start from the stick

1. In the settings of the firmware (BIOS), turn *Secure Boot* off and set the SATA mode to *AHCI*. Windows on the same computer may not start until you change this back.
2. Start from the stick. The key for the boot menu is often F12, F9 or Esc.

### 4. Try or install

- **Try it** changes nothing on your drives. What you save is gone when you turn the computer off.
- **Install** asks for a drive, your region and keyboard, your name and a password. It **erases the whole drive**, and only after you type `ERASE`. Installing next to Windows or Linux is planned, but not possible yet.

Take the stick out when VayraOS restarts. If you forget your password, your files cannot be recovered.

### 5. Keep it up to date

*Settings > System > Software Update* looks for a new version once a day and downloads it. It is used after the next restart, and VayraOS never restarts without asking. If a new version does not start, the computer goes back to the one before by itself.

### Without a spare computer

On a Mac you can run it in a window; [CONTRIBUTING.md](CONTRIBUTING.md) shows how.

What does not work yet is listed under [Known limits](docs/ROADMAP.md#known-limits).

---

## Join Us & Contribute

Building an operating system from scratch is a big, rewarding journey — and we'd love for you to be part of it. You don't need to be a kernel veteran to help; there's meaningful work at every layer.

### Ways You Can Help

- **Try it out & report bugs** — Boot VayraOS in QEMU, push it, break it, and tell us what feels rough.
- **Design & UX** — Help refine the desktop and mobile experience, icons, typography, and everyday usability.
- **Apps & Tools** — Improve built-in apps or imagine new native tools that belong in a lightweight OS.
- **Web & Media** — Help bring modern web layouts, image/audio formats, and multilingual scripts to life.
- **Core OS & Security** — Contribute to scheduling, drivers, networking, encryption, and testing.
- **Documentation & Ideas** — Improve guides, share feedback, or propose directions in Issues.

### Getting Started

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to set up your computer, build, test and send a change.

*Every bug report, design critique, line of code, and suggestion helps move VayraOS forward.*

---

## Licence

VayraOS is free software under the [Apache License 2.0](LICENSE). Parts made by others keep their own licences, which are in their folders; see [NOTICE](NOTICE).

The images on the Releases page contain no H.264 and H.265, because patents cover them in some countries. Videos in AV1, VP8 and VP9 play. [docs/CODECS.md](docs/CODECS.md) says more.

---

<div align="center">

**Let's build something light, private, and genuinely useful — together.**

</div>
