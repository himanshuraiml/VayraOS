# VayraOS — Complete Sprint-Wise Implementation Plan

> **Status note:** items marked done here are mostly logic prototypes. See [ROADMAP.md](ROADMAP.md) for what really works.

> **Tagline**: *Light. Connected. Local-First.*  
> **Native App Package**: `.apx` (Adaptive Package)

This plan translates [FEATURE_BLUEPRINT.md](file:///Users/himanshurai/project/NEW_OS/docs/FEATURE_BLUEPRINT.md) into **2-week execution sprints** across four phases, preserving our locked targets:
- **Phone**: 2–4 GB RAM (**<350 MB OS idle**), **2-day standby**
- **Laptop**: 8 GB+ RAM, full multitasking on AC power
- **AI**: on-demand **mmap'd INT4 SLM** (0 MB idle on battery) + laptop NPU offload over Sutra Link

```mermaid
flowchart LR
    S0["Sprint 0: Foundation (DONE)"] --> P0["Phase 1: P0 Core (Sprints 1–6)"]
    P0 --> P1["Phase 2: P1 Daily Driver (Sprints 7–14)"]
    P1 --> P2["Phase 3: P2 Ecosystem & AI (Sprints 15–20)"]
    P2 --> HW["Phase 4: Real Hardware & Release (Sprints 21–24)"]
```

---

## Completed Baseline

### Sprint 0 — Architecture, Microkernel Bring-Up & Prototype *(DONE)*
- **Delivered**:
  - Rust workspace (`abi`, `hal`, `kernel`) targeting `aarch64-unknown-none`
  - `EL2 → EL1` boot stub, `CPACR_EL1` FP/SIMD, DTB parser (`hal::dtb`)
  - Hardware **W^X Stage-1 MMU** (2 MiB L2 blocks, EL1-only MMIO) + D/I caches
  - **GICv3** interrupts + real one-shot **ARM Generic Timer** wakeup from `WFI`
  - **EL1 → EL0** privilege drop + `SVC #0` syscalls (`SYS_WRITE`, `SYS_EXIT`)
  - `CapabilityTable`, zero-copy `IpcRing`, `EnergyScheduler` (safe-point freezing, wakeup budgets)
  - `SoftBusRouter` + **live 2-VM Ethernet handoff** (`EtherType 0x88B5`) over `virtio-net` v2
  - `AiDaemon` lifecycle (sleep-on-idle, pressure eviction, thermal step-down)
  - **VirtIO-GPU v2** 640×480 framebuffer rendering Phone (1-pane) & Laptop (3-pane) UI
- **Verified**: **19/19 host unit tests pass** + live dual-VM QEMU boot verified.

---

## Phase 1: P0 Core OS Foundation (Sprints 1–6 — 12 Weeks)

| Sprint | Goal | Key Deliverables | Exit Criteria / Proof |
| :--- | :--- | :--- | :--- |
| **Sprint 1** | **Per-Process Virtual Memory & Buddy Allocator** | Replace fixed 16 MiB bitmap with full DTB-driven buddy/slab allocator (`free_frame` active); per-process `TTBR0_EL1` 4 KiB page tables; lazy demand paging & CoW page fault handler | Two EL0 processes run with isolated address spaces; wild write faults only the offending task |
| **Sprint 2** | **Preemptive Multitasking & Syscall ABI** | Wire `context.rs::switch_context` into timer IRQ; full `SVC #0` ABI (`SPAWN`, `YIELD`, `SEND_IPC`, `RECV_IPC`, `MAP_SHMEM`, `SLEEP_NS`, `EXIT`); SMP spinlocks & secondary core bring-up | 4 concurrent EL0 tasks preempt cleanly across 2+ QEMU vCPUs with zero crashes |
| **Sprint 3** | **Memory Pressure & zRAM Compression** | Kernel `MemoryPressure` monitor (`Normal`/`Elevated`/`Critical`); LZ4 in-RAM compressed swap (`zRAM`); automatic eviction order (page cache → idle AI weights → frozen apps) | Stress test allocates past 90% RAM: idle AI evicted first, frozen apps compress cleanly, UI stays responsive |
| **Sprint 4** | **Unified Push Daemon & Battery/AC Policy** | Userspace `pushd` (single coalesced socket); wakeup-window batching; AC/battery power-state driver switching **suspend-to-zRAM (battery)** ↔ **persistent multitasking (AC)** | Background apps stay frozen on battery, wake strictly on push/alarm; resume <50 ms |
| **Sprint 5** | **Damage-Tracked Adaptive Compositor & Input** | `virtio-input` (keyboard/touch/pointer) driver; damage-rectangle tracking in `gpu.rs`; shared font/shape atlas; gesture nav (Phone) + resizable windows & focus (Laptop) | Redrawing a blinking cursor transfers <1% of framebuffer; smooth keyboard/touch input in QEMU |
| **Sprint 6** | **Real Sutra Link Daemon, Encryption & Keystore** | Move `SoftBusRouter` to userspace `softbusd` over `virtio-net` + noise/ChaCha20-Poly1305 session encryption; `keystored` + hardware-backed signing; epoch revocation UI | Encrypted 2-VM handoff + shared clipboard; revoked laptop rejected immediately |

**Phase 1 Milestone Gate**: Bootable multi-process `aarch64` OS with isolated EL0 apps, graphical shell, input, zRAM, Unified Push, and encrypted 2-VM Sutra Link.

---

## Phase 2: P1 Daily Driver (Sprints 7–14 — 16 Weeks)

| Sprint | Goal | Key Deliverables | Exit Criteria / Proof |
| :--- | :--- | :--- | :--- |
| **Sprint 7** | **Storage Driver & Encrypted CoW Filesystem** | `virtio-blk` v2 driver; crash-safe CoW filesystem (inspired by F2FS/Btrfs concepts) with inline AES-XTS file-based encryption; async writeback coalescing | Survives simulated mid-write power cut with zero corruption; read/write verified from EL0 |
| **Sprint 8** | **Network Stack (TCP/IP, DNS, TLS)** | Userspace `netd` (IPv4/IPv6, DHCP, TCP/UDP, DNS cache, TLS 1.3); DTIM/power-save flags; batched keepalives integrated with `pushd` | Fetches HTTPS payload in QEMU; zero idle polling when sockets are quiet |
| **Sprint 9** | **Wireless Radio & Telephony Abstraction** | Userspace `radiod` HAL traits for Wi-Fi, BLE, and cellular modem; voice call/SMS/emergency real-time priority class exempt from `BatterySaver` freeze | Simulated incoming call preempts background tasks and rings with zero UI lag |
| **Sprint 10** | **Audio Pipeline & Low-Power Offload** | Userspace `audiod` zero-copy ring mixer; VirtIO-sound / DSP offload interface; Bluetooth codec routing; screen-off playback mode | Continuous audio playback while screen/UI compositor sleeps |
| **Sprint 11** | **Camera / ISP & Hardware Video** | Camera zero-copy DMA buffer pool; VPU decode/encode HAL traits; **virtual camera over Sutra Link** (Laptop uses Phone camera) | Laptop VM receives live synthetic camera frame stream from Phone VM |
| **Sprint 12** | **Location, Sensors & Notification Center** | `sensord` (accel, gyro, proximity, ambient light, GPS coarse→fine); central `notifd` holding icons/text while keeping target app frozen | Tap notification → lazy-thaws target app straight into `route_id` |
| **Sprint 13** | **Core Native System Apps** | Single-codebase adaptive apps: **Settings**, **Files**, **Notes**, **Contacts/Calendar**, **Terminal** (Laptop), **Dialer/Messages** (Phone) | Same binary runs cleanly on Phone (1-pane) & Laptop (3-pane) with handoff |
| **Sprint 14** | **Lightweight Sandboxed Web Engine** | Sandboxed renderer process per origin; shared read-only font/shader cache; aggressive off-screen image discard & JS timer freezing for hidden tabs | 1 active tab stays responsive; 5 background tabs consume <25 MB total compressed RAM |

**Phase 2 Milestone Gate**: Daily-driver feature set running smoothly under **<350 MB idle RAM** in QEMU Phone profile.

---

## Phase 3: P2 Ecosystem & AI (Sprints 15–20 — 12 Weeks)

| Sprint | Goal | Key Deliverables | Exit Criteria / Proof |
| :--- | :--- | :--- | :--- |
| **Sprint 15** | **Real On-Device INT4 SLM Inference** | Integrate tiny quantized inference engine (e.g., GGUF INT4) inside userspace `aid` using **`mmap()` directly from encrypted FS**; zero-copy tensor IPC rings | Runs local prompt on CPU; `MemoryPressure::Elevated` unloads weights to **0 MB idle** |
| **Sprint 16** | **Distributed NPU Offload (Phone → Laptop)** | Stream quantized prompt/KV requests over encrypted `softbusd`; live failover to phone CPU/SLM if laptop sleeps or disconnects | Kill Laptop VM mid-generation → Phone finishes response seamlessly on local CPU |
| **Sprint 17** | **Capability-Gated AI Agents** | Structured tool-calling layer; per-action capability checks (`INVOKE_AI`, `READ_NOTIF`, `NET_OUT`); user confirmation prompt for destructive actions | Agent summarizes notifications offline; blocked from sending SMS/files without explicit grant |
| **Sprint 18** | **Verified Boot & Atomic A/B OTA Updates** | Signed kernel/system image manifest; dual A/B root partitions; health-check watchdog with automatic rollback on boot failure | Corrupt Slot B intentionally → bootloader automatically rolls back to healthy Slot A |
| **Sprint 19** | **Native App Package Format & Delta Store** | Signed AOT bundle format (`.apx` — Adaptive Package); content-addressed shared libs; binary delta patcher; Wi-Fi + charging-only update policy | App update downloads only changed blocks; signature tampering rejected at install |
| **Sprint 20** | **Developer SDK, Wasm Plugins & Cloud Sync** | Cross-device Rust/declarative-UI SDK + simulator; Wasm/WASI sandbox host for portable plugins; chunk-deduplicated E2E encrypted cloud backup | External test app builds once, passes sandbox tests, and syncs state Phone ↔ Laptop |

**Phase 3 Milestone Gate**: Complete OS ecosystem with real on-device/distributed AI, signed updates, and developer SDK.

---

## Phase 4: Real Hardware & Release Readiness (Sprints 21–24 — 8 Weeks)

| Sprint | Goal | Key Deliverables | Exit Criteria / Proof |
| :--- | :--- | :--- | :--- |
| **Sprint 21** | **UEFI / ARM64 `Image` Header & Real DTB** | Add standard 64-byte ARM64 Linux `Image` header + UEFI boot stub; parse real hardware DTB (`/memory`, `/cpus`, GICv3, UART, clocks) | Boots on real ARM64 dev board / laptop (e.g., Raspberry Pi 5 / Qualcomm ARM64 kit) |
| **Sprint 22** | **Real Silicon Power, DVFS & Thermals** | Hardware P-state/DVFS scaling; real thermal zone sensors wired to `AiDaemon::thermal_policy`; deep sleep (`PSCI CPU_SUSPEND`) | Measured idle wattage meets **2-day standby** projection on reference battery |
| **Sprint 23** | **Security Audit, Fuzzing & Soak Testing** | Fuzz syscall parser, DTB parser, IPC rings, Sutra Link frame decoder, and FS metadata; 72-hour continuous Phone ↔ Laptop soak test | Zero kernel panics, zero memory leaks, zero capability escalations |
| **Sprint 24** | **Performance Tuning & v1.0 Release** | Profile boot time, frame pacing (90/120 Hz), cold app launch, and idle RAM; lock release manifests and documentation | **<350 MB idle phone RAM**, cold boot <3s, signed v1.0 release image |

---

## Continuous Sprint Exit Gates (Every Sprint Must Pass)

| Metric | Target | Enforcement |
| :--- | :--- | :--- |
| **Host Unit Tests** | 100% pass (`cargo test`) | Required before merge |
| **Live QEMU Boot** | Zero unhandled EL1/EL0 exceptions | Automated smoke script |
| **Phone Idle RAM** | **<350 MB** (kernel + P0/P1 daemons + shell) | Tracked from Sprint 6 onward |
| **Idle AI RAM (Battery)** | **0 MB** after idle timeout | Verified every AI sprint |
| **Idle Wakeups (Battery)** | **≤1/sec** for background tasks | Checked via `EnergyScheduler` counters |
| **Security Invariant** | Zero ambient root; EL0 never maps MMIO | Checked in MMU & capability tests |
