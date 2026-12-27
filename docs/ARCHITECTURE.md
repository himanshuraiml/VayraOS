# VayraOS — Architecture & Design Specification

> **Tagline**: *Light. Connected. Local-First.*  
> **Name Origin**: Inspired by Sanskrit *Vāyu* (wind/lightness) + *aura* — symbolizing a fast, lightweight, effortlessly connected operating system.  
> **Sutra Link**: the name of the technology that connects phone and laptop. *Sūtra* is Sanskrit for thread.  
> **Native App Package**: `.apx` (Adaptive Package)

## 1. Vision & Goals

**VayraOS** is a **HarmonyOS-style native, distributed microkernel operating system** built specifically for **mobile phones and laptops** (and tablets in between). Like **HarmonyOS NEXT**, it uses a single unified native OS core, drops legacy Android/JVM compatibility layers for speed and battery life, and connects nearby devices over the low-latency **Sutra Link**.

### Core Design Decisions

| Dimension | Decision | Rationale |
| :--- | :--- | :--- |
| **OS Model** | HarmonyOS-style native distributed microkernel | Single unified OS core across phone & laptop; zero JVM/legacy runtime bloat |
| **Language Stack** | Rust (`no_std` kernel) + minimal Assembly | Memory safety without GC pauses; zero need to invent a new programming language |
| **Primary Target** | `aarch64` (ARM64) first, `x86_64` secondary | Matches modern mobile phones & ARM laptops natively; `x86_64` for traditional laptops |
| **Cross-Device Layer** | **Sutra Link** (device discovery & continuity) | Phone & laptop seamlessly share screen, camera, keyboard, files, and NPU/AI compute |
| **AI Integration** | Userspace AI Daemon + distributed NPU/GPU/CPU pooling | Local-first, sleep-on-idle; phone can offload heavy prompts to laptop NPU over Sutra Link |
| **Scheduling & Power** | Tickless, energy-aware scheduler + background freezing | Deterministic low-latency UI + strict mobile battery budgets on battery, boost on AC |
| **Security & Apps** | Capability-based security + pure native app packages | No ambient root authority; declarative adaptive UI compiled AOT + optional Wasm sandbox |
| **First Milestone** | Design spec + bootable microkernel skeleton | Validated core ABI, HAL, Sutra Link descriptors, memory, interrupts & tickless scheduler |

---

## 2. Why No New Programming Language?

Creating a custom programming language alongside a new OS multiplies risk and slows down every layer (compiler bugs, missing IDE/debugger tooling, no ecosystem). **Rust** already provides:
- Compile-time memory and thread safety in kernel space (`no_std`, no GC).
- Zero-cost abstractions matching C/C++ performance.
- Explicit `unsafe` boundaries for hardware registers, page tables, and context switches.
- Native compilation to `x86_64`, `aarch64`, and `wasm32` from one toolchain.

Small amounts of **Assembly** are used strictly for CPU bootstrap, interrupt stubs, and context switching.

---

## 3. High-Level System Architecture

```mermaid
flowchart TB
    subgraph Apps["Native Applications (No JVM / No Legacy Layer)"]
        Native["Pure Native Apps (AOT Compiled, Declarative Adaptive UI)"]
        Wasm["Optional Wasm/WASI Portable Plugins"]
    end

    subgraph Continuity["Sutra Link & Adaptive Shell"]
        SoftBus["Sutra Link (Discovery, Virtual Hardware, Continuity)"]
        MobileUI["Mobile UI (Touch, Single-Task, Fold-Aware)"]
        LaptopUI["Laptop UI (Multi-Window, Trackpad/KB, Multi-Screen)"]
    end

    subgraph Services["Core Userspace Services"]
        AID["AI Daemon (Local SLM + Distributed NPU Offload, Sleep-on-Idle)"]
        FS["Distributed Filesystem & Storage Service"]
        Net["Network & Radio Service (Wi-Fi / BLE / Cellular)"]
        Drv["Sandboxed Driver Servers (Display, Input, Camera, Audio)"]
    end

    subgraph Kernel["Microkernel (EL1 / Ring 0) — Rust no_std"]
        Cap["Capability Manager (Local & Cross-Device)"]
        IPC["Fast IPC & Zero-Copy Shared Memory"]
        Sched["Tickless Energy-Aware Scheduler (Deterministic Latency)"]
        MM["Memory & IOMMU Manager"]
        Pwr["Power / DVFS / Thermal Coordinator"]
        HAL["Architecture HAL (aarch64 primary | x86_64 secondary)"]
    end

    Hardware["Hardware: Mobile & Laptop SoCs (big.LITTLE / P+E, GPU, NPU, RAM, UFS/NVMe, Display, Battery)"]

    Apps --> Continuity
    Apps --> IPC
    MobileUI --> Drv
    LaptopUI --> Drv
    Services --> IPC
    SoftBus <-->|"Encrypted P2P / Virtualized Caps"| AID
    AID <-->|"Zero-Copy Ring Buffer"| Apps
    IPC --> Cap
    Cap --> Sched
    Sched --> Pwr
    Pwr --> HAL
    MM --> HAL
    HAL --> Hardware
```

---

## 4. Key Factors to Consider Before Scaling Beyond QEMU

### 4.1 Hardware Drivers & Silicon Enablement (Hardest Problem)
- **Desktop/laptop (`x86_64`)**: UEFI, ACPI, NVMe, USB/xHCI, Intel/AMD GPUs, Wi-Fi.
- **Mobile/tablet (`aarch64`)**: Closed-source SoC firmware, Device Tree (DTB), UFS storage, MIPI DSI displays, touch controllers, cellular modems, ISPs (cameras), and proprietary NPU drivers.
- **Mitigation**: Keep drivers in isolated userspace servers behind versioned HAL/IPC interfaces. Validate early on QEMU and open reference boards (e.g., Raspberry Pi, Framework laptops, RISC-V/ARM dev kits).

### 4.2 Power Management, Battery & Thermals
- **Tickless Kernel**: Replace periodic timer ticks with one-shot hardware timer deadlines (`TSC-deadline` / `ARM Generic Timer`) so idle cores stay in deep C-states/WFI.
- **Adaptive Power Profiles**:
  - `BatterySaver`: Aggressive background app freezing, batched wakeups, AI Daemon strictly on-demand, efficiency cores preferred.
  - `Balanced`: Moderate background quotas, dynamic DVFS scaling.
  - `Performance`: Full P-core boost, relaxed thermal throttling on AC/desktop.
- **Thermal Throttling**: Kernel tracks thermal zones and smoothly reduces DVFS operating points and AI inference concurrency before hardware shutdown limits.

### 4.3 AI Model Runtime & Hardware Acceleration
- **Out of Kernel**: Never run neural network inference in ring 0.
- **Zero-Copy Shared Memory**: Apps pass tensor buffers and token streams to the AI Daemon via capability-checked shared-memory rings (no double-copying across IPC boundaries).
- **Compute Dispatch**: Unified backend abstraction routing quantized models (e.g., INT4/INT8/FP16) to **NPU → GPU → CPU** based on model size, latency target, and battery state.
- **Sleep-on-Idle**: Unload idle model weights or page them out cleanly; zero background polling when no prompt/event is pending.
- **Privacy & Cloud Fallback**: Local-first by default; any cloud fallback requires an explicit user-granted network capability.

### 4.4 Security & Trust Model
- **No Ambient Authority**: Every process starts with zero permissions and only holds explicit **capabilities** (handles with rights bitmasks: `READ`, `WRITE`, `MAP_SHMEM`, `INVOKE_AI`, `NET_OUT`, `POWER_ADMIN`).
- **Verified Boot & Immutable System**: Signed kernel and core service images with atomic A/B updates and rollback protection.
- **AI Agent Guardrails**: AI Daemon outputs cannot invoke system actions directly—they must go through explicit, revocable user-facing capabilities.

### 4.5 Cross-Device Adaptive UI & Ecosystem
- One compositor API emitting semantic layout hints (`form_factor: Phone | Tablet | Laptop | Desktop`, pointer vs. touch input, screen DPI, fold/hinge state).
- Wasm/WASI lets a single app binary run across phones (`aarch64`) and desktops (`x86_64`) without recompilation.
- **Developer Experience**: A clean SDK, simulator, and clear compatibility story (e.g., optional Linux/POSIX compatibility layer later) are essential for attracting apps.

### 4.6 Filesystem, Storage & Memory Pressure
- Copy-on-write, crash-safe filesystem (flash-friendly for NVMe/UFS/eMMC wear leveling).
- Compressed memory/swap strategy (`zram`-style) and strict per-app memory budgets for mobile devices.

---

## 5. Repository Structure

```text
NEW_OS/
├── Cargo.toml              # Rust workspace root (abi, hal, kernel)
├── docs/
│   ├── ARCHITECTURE.md     # This specification
│   └── ROADMAP.md          # Build setup & phased milestones (M0–M5)
├── abi/                    # no_std shared ABI: capabilities, IPC, power & AI descriptors
├── hal/                    # no_std Hardware Abstraction Layer traits (x86_64, aarch64)
└── kernel/                 # no_std bare-metal microkernel skeleton & linker script
```

- `abi` and `hal` are pure `no_std` Rust crates with **host unit tests** so core invariants (capability rights, IPC message headers, power transitions, frame allocation, scheduler budgets) can be tested directly with `cargo test`.
- `kernel` targets `x86_64-unknown-none` and links cleanly with `kernel/x86_64.ld`.
