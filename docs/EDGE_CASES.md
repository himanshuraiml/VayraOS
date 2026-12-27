# VayraOS — Edge Cases, Failure Modes & Safety Invariants

> *Light. Connected. Local-First.*

This document tracks the critical architecture and low-level edge cases identified for our **HarmonyOS-style native, distributed microkernel OS** (`aarch64` primary, `x86_64` secondary).

---

## 1. ARM64 Early Boot & Hardware Discovery

| Edge Case | Risk | Decided Policy |
| :--- | :--- | :--- |
| Bootloader enters kernel at **EL2** instead of **EL1** | Touching `VBAR_EL1` or EL1 system regs faults or traps | Inspect `CurrentEL` in `boot.S`; if EL2, configure `HCR_EL2.RW = 1` (AArch64 EL1), mask DAIF, and `eret` to EL1h before Rust runs |
| Incoming **DTB pointer (`x0`)** clobbered | Kernel cannot discover RAM bounds, CPUs, or peripherals | Preserve `x0` in callee-saved `x19` across `.bss` zeroing and pass to `kernel_main(dtb_ptr)` |
| **Frame allocator overlaps kernel** | Allocating a frame corrupts `.text`/`.bss`/boot stack | Export `__kernel_end` from `aarch64.ld` and always reserve `[__kernel_start, __kernel_end)` and the DTB range |
| **Hardcoded RAM size** | Crashes on devices with less RAM or wastes RAM on laptops | Parse DTB `/memory` node (or UEFI memory map) dynamically in Milestone M1 |
| **Unaligned stack (`SP`)** | AArch64 hardware raises SP alignment fault | Always enforce 16-byte alignment on `__stack_top` and every task kernel stack |

---

## 2. Tickless Scheduler & Background Freezing

| Edge Case | Risk | Decided Policy |
| :--- | :--- | :--- |
| Freezing a `Background` task **mid-IPC** or holding a lock | Foreground UI or AI Daemon stalls indefinitely (deadlock) | **Safe-point freezing**: mark `pending_freeze = true` if `in_flight_ipc > 0`; complete drain within a short grace period, then freeze |
| **Priority inversion** | Low-priority background task blocks a high-priority foreground caller | Temporary **priority inheritance** while servicing a foreground IPC request |
| **Timer drift / missed wakeup** | Sleeping tasks never wake or CPU wakes needlessly | Always compute the earliest `wake_at_ns` across non-frozen sleeping tasks and disarm timer when `None` |
| **SMP multi-core races** | Corrupt runqueues when scaling to 8+ phone/laptop cores | Introduce per-core runqueues + ticket/MCS spinlocks before enabling secondary cores |

---

## 3. Distributed Soft Bus (Phone ↔ Laptop)

| Edge Case | Risk | Decided Policy |
| :--- | :--- | :--- |
| **Mid-handoff / mid-AI offload disconnect** | Hung app or lost user prompt when walking out of range | **Graceful local fallback**: AI Daemon retries on local CPU/SLM; app handoff rolls back cleanly to local state |
| **Unpaired or compromised peer device** | Revoked laptop/phone keeps calling remote camera/NPU | **Epoch-based revocable tokens**: every `CrossDeviceCapability` carries a `pairing_epoch`; bumping the device epoch invalidates all old tokens instantly |
| **Idle radio battery drain** | Always-on Wi-Fi Direct drains mobile battery in hours | **Two-stage discovery**: low-power BLE advertisement/wake first; bring up Wi-Fi Direct / high-bandwidth link only when a service session opens |
| **Untrusted AI output** | Prompt injection tries to invoke privileged Soft Bus APIs | AI Daemon never holds ambient privileges; cross-device actions require explicit, user-granted capability tokens |

---

## 4. Memory Pressure (OOM), Thermal Runaway & Crash Recovery

| Edge Case | Risk | Decided Policy |
| :--- | :--- | :--- |
| **Low RAM on mobile** | Sudden app kills lose user work or thrash storage | **Tiered pressure policy**: (1) evict idle AI model weights, (2) compress/suspend background apps, (3) hard-kill lowest-priority background task only as last resort |
| **Thermal runaway during AI inference** | Phone overheats, throttles abruptly, or shuts down | Step down compute smoothly: full NPU → throttled NPU/GPU → efficiency-core CPU; pause non-interactive background AI jobs |
| **Bad OS update / boot loop** | Bricked phone or laptop after OTA | Verified boot + **atomic A/B partitions** with automatic rollback if new kernel fails health checks |
| **DMA / cache coherency (NPU & GPU)** | Stale tensor reads over zero-copy shared memory | Explicit cache clean/invalidate barriers (`dc civac` on ARM64) or hardware-coherent IOMMU mappings for shared buffers |
