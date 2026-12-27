# VayraOS v1.0 Prototype — Release & Architecture Summary

> **Status note:** items marked done here are mostly logic prototypes. See [ROADMAP.md](ROADMAP.md) for what really works.

> **Tagline**: *Light. Connected. Local-First.*  
> **Name Origin**: Sanskrit *Vāyu* (wind/lightness) + *aura*  
> **Native App Package**: `.apx` (Adaptive Package)  
> **Primary Target**: `aarch64` (ARM64) mobile & laptop; `x86_64` secondary via HAL

---

## Completed Milestones (Sprints 0–24)

| Phase | Scope | Key Modules |
| :--- | :--- | :--- |
| **Sprint 0** | Boot, W^X MMU, GICv3, Tickless Timer, EL0 `SVC #0` | `kernel/src/{boot.S, mmu.rs, gic.rs, timer.rs, interrupts.rs, proc.rs, virtio.rs, gpu.rs}` |
| **Phase 1 (Sprints 1–6)** | Buddy Allocator, Syscall ABI, SpinLock, zRAM, Unified Push, Damage Compositor, Keystore | `abi/src/{caps.rs, ipc.rs, syscall.rs}`, `hal/src/{buddy.rs, sync.rs, zram.rs, push.rs, compositor.rs, keystore.rs}` |
| **Phase 2 (Sprints 7–14)** | Encrypted CoW FS, `netd`, `radiod`, `audiod`, Virtual Camera, `notifd`, `.apx` Apps, Web Engine | `hal/src/{fs.rs, net.rs, telephony.rs, audio.rs, camera.rs, notif.rs, apps.rs, web.rs}` |
| **Phase 3 (Sprints 15–20)** | INT4 SLM Math, AI Agent Guardrails, A/B OTA Rollback, `.apx` Signing, Cloud Sync Policy | `hal/src/{slm.rs, agent.rs, ota.rs, apx.rs, sync_policy.rs}` |
| **Phase 4 (Sprints 21–24)** | ARM64 `Image` Header, PSCI/DVFS, Deterministic Fuzz Suite, v1.0 Release Manifest | `hal/src/{image_hdr.rs, psci.rs, fuzz.rs}` |

---

## Locked Performance & Security Invariants

- **Phone OS Idle Target**: `<350 MB` RAM (2–4 GB device), **2-day standby**
- **AI Idle RAM on Battery**: `0 MB` (mmap'd INT4 weights unloaded on idle/pressure)
- **Background Wakeups (Battery)**: `≤1/sec` via `EnergyScheduler` + `UnifiedPushDaemon`
- **Hardware W^X**: RX-only code vs. RW+NX data, EL1-only Device MMIO
- **No Ambient Authority**: capability-gated local IPC, Soft Bus, virtual camera, and AI agents

---

## Quick Run Commands

### 1. Run All Host Unit & Fuzz Tests
```bash
cargo test --workspace --exclude new_os_kernel
```

### 2. Build Release `aarch64` Kernel
```bash
cargo build -p new_os_kernel --target aarch64-unknown-none --release
```

### Run it (macOS)
```bash
scripts/run.sh
```
Builds, creates `vayraos_data.img` for your files on first use, and opens VayraOS in a window.

### 3. Boot Dual-VM Encrypted Soft Bus + Graphical UI (macOS Cocoa)
**Terminal 1 — Laptop (`mac=...:02`, 3-pane UI):**
```bash
qemu-system-aarch64 -machine virt,gic-version=3 -global virtio-mmio.force-legacy=false \
  -cpu cortex-a57 -smp 4 -m 128M -display cocoa -serial stdio \
  -device virtio-gpu-device \
  -device virtio-net-device,netdev=n0,mac=52:54:00:00:00:02 \
  -netdev socket,id=n0,listen=127.0.0.1:12346 \
  -kernel target/aarch64-unknown-none/release/new_os_kernel
```
**Terminal 2 — Phone (`mac=...:01`, 1-pane UI):**
```bash
qemu-system-aarch64 -machine virt,gic-version=3 -global virtio-mmio.force-legacy=false \
  -cpu cortex-a57 -smp 4 -m 128M -display cocoa -serial stdio \
  -device virtio-gpu-device \
  -device virtio-net-device,netdev=n0,mac=52:54:00:00:00:01 \
  -netdev socket,id=n0,connect=127.0.0.1:12346 \
  -kernel target/aarch64-unknown-none/release/new_os_kernel
```
