# VayraOS — Roadmap

> *Light. Connected. Local-First.* One native OS for laptop and mobile, built and tested in QEMU laptop mode first.

A stage is finished only when its "Finished when" test passes on a booted system. Logic that
only passes unit tests does not count.

| Stage | Build | Finished when | Status |
| :--- | :--- | :--- | :--- |
| **1. Real kernel** | Process memory, multitasking, program loader, system calls | Two separate apps run together; one crashes and the other continues | **In progress** (test passes; items below remain) |
| **2. Storage** | Real filesystem, folders, user library, shell | Files survive a restart and a sudden power cut | Not started |
| **3. Desktop** | Window server, laptop and phone layouts, Files, text editor, Terminal, Settings | Create, edit, copy and delete files using separate apps | Not started (current desktop runs inside the kernel) |
| **4. Network and security** | Internet, TLS, real encryption, login, app permissions | An HTTPS page downloads safely | Not started |
| **5. Phone-laptop link** | Secure pairing, file sharing, shared clipboard, continue an app on the other device | Works between two QEMU machines | Not started |
| **6. Browser and media** | Simple page reader, then a ported browser engine, sound, images | Common websites open and work | Not started |
| **7. Product** | App installer, updates, crash reports, one real laptop, then one real phone | A new user can install it and use it daily | Not started |

## Stage 1 checklist

- [x] Kernel memory hidden from programs; private address space per process
- [x] Program (ELF) loader; programs built from `user/`
- [x] Preemptive multitasking with full register save
- [x] A crashing program is killed and cleaned up; the rest keeps running
- [x] System calls: write, exit, yield, sleep, spawn, wait, getpid, map memory, time, free memory
- [x] RAM size read from the device tree (up to 1 GiB used)
- [x] Panic messages; checksummed desktop state with fallback
- [ ] Message passing (IPC) and shared memory, checked by capabilities
- [ ] Kernel heap
- [ ] Interrupt-driven drivers (input is polled every 4 ms)
- [ ] Multi-core, and RAM above 1 GiB

## Known limits

- Soft Bus "encryption", `.apx` "signatures" and the filesystem cipher are placeholders with **no real
  security**, and the session key is in the source. Do not rely on them. Replaced in Stage 4.
- The phone-to-laptop demo sends one frame, and the laptop only listens for 0.5 s after boot.

## Test

```bash
rustup target add aarch64-unknown-none && brew install qemu   # once
cargo test                                                    # portable logic, on the host
python3 scripts/boot_test.py                                  # boots the real kernel in QEMU
```

---

# Historical milestones

The table below predates this roadmap. "Done" there means a logic prototype, not a finished feature.

| Milestone | Scope | Exit Criteria |
| :--- | :--- | :--- |
| **M0 — Foundation** *(Done)* | Architecture spec, workspace (`abi`, `hal`, `kernel`), capability/power/AI & **Distributed Soft Bus** descriptors, microkernel skeleton | `cargo test` passes on host; architecture aligned with mobile + laptop native OS |
| **M1 — First Boot (QEMU)** *(Done)* | `aarch64` boot stub (`EL2→EL1`, `CPACR_EL1` FP/SIMD, `DTB` preserved), PL011 UART formatting, `VBAR_EL1` fault diagnostics, `no_std` DTB RAM parser, guarded frame allocator | **Live QEMU boot verified** (`kernel_end=0x40094000`, `free_frames_tracked=4095`, clean `WFI` halt loop) |
| **M2 — Tickless Core & IPC** *(Done — MMU paging next)* | `ARM Generic Timer` (`CNTFRQ_EL0`/`CNTVCT_EL0`/`CNTV_CVAL_EL0`), fixed-size `CapabilityTable` with attenuation & revocation, zero-copy `IpcRing` | **11/11 host tests pass** & **live QEMU verified** (`freq=62500000Hz`, timer disarmed, `AiDaemon` received zero-copy msg `0xa101`) |
| **M3 — Energy-Aware Scheduler** *(Done)* | Shared `hal::scheduler::EnergyScheduler`, safe-point freezing, per-task wakeup budgets, deterministic UI priority (`Foreground` first) | **14/14 host tests pass** & **live QEMU verified** (`BatterySaver=1` vs `Performance=20` wakeups, `safe_point_freeze=OK`) |
| **M4 — Distributed Soft Bus & AI Daemon** *(Done)* | `hal::softbus::SoftBusRouter` (`BleWake` → `WifiDirectSession`, epoch revocation, local fallback) + `hal::ai_daemon::AiDaemon` (sleep-on-idle, memory eviction, thermal step-down) | **17/17 host tests pass** & **live QEMU verified** (`phone->laptop_npu=OK`, `disconnect_fallback=OK`, `epoch_revoke=OK`, `ai_sleep_on_idle=OK`) |
| **M5 — Native Declarative UI & Apps** *(Done)* | `hal::ui` single-codebase adaptive layout (`SingleTaskTouch` / `SplitPane` / `MultiWindow`) + capability-gated `handoff_app` | **19/19 host tests pass** & **live QEMU verified** (`adaptive_handoff(Phone:1pane->Laptop:3pane)=OK`) |
