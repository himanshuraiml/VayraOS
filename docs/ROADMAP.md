# VayraOS — Development Roadmap & Setup Guide

> *Light. Connected. Local-First.* — Native `.apx` Adaptive Packages

## Current Host Tooling Status

Your machine currently has:
- `rustc` / `cargo` / `rustup` (`stable-aarch64-apple-darwin`)
- Installed targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `wasm32-unknown-unknown`

To compile and boot the bare-metal kernel in QEMU, install:

```bash
# 1. Bare-metal ARM64 primary target (and x86_64 secondary for traditional laptops)
rustup target add aarch64-unknown-none
rustup target add x86_64-unknown-none

# 2. QEMU emulator (via Homebrew on macOS)
brew install qemu
```

## Running Tests Today (No Extra Installs Needed)

The `abi` and `hal` crates (including Distributed Soft Bus, capability, and power policy types) are unit-tested on the host:

```bash
cargo test -p new_os_abi -p new_os_hal
```

## Phased Milestones (HarmonyOS-Style Native Mobile + Laptop Pivot)

| Milestone | Scope | Exit Criteria |
| :--- | :--- | :--- |
| **M0 — Foundation** *(Done)* | Architecture spec, workspace (`abi`, `hal`, `kernel`), capability/power/AI & **Distributed Soft Bus** descriptors, microkernel skeleton | `cargo test` passes on host; architecture aligned with mobile + laptop native OS |
| **M1 — First Boot (QEMU)** *(Done)* | `aarch64` boot stub (`EL2→EL1`, `CPACR_EL1` FP/SIMD, `DTB` preserved), PL011 UART formatting, `VBAR_EL1` fault diagnostics, `no_std` DTB RAM parser, guarded frame allocator | **Live QEMU boot verified** (`kernel_end=0x40094000`, `free_frames_tracked=4095`, clean `WFI` halt loop) |
| **M2 — Tickless Core & IPC** *(Done — MMU paging next)* | `ARM Generic Timer` (`CNTFRQ_EL0`/`CNTVCT_EL0`/`CNTV_CVAL_EL0`), fixed-size `CapabilityTable` with attenuation & revocation, zero-copy `IpcRing` | **11/11 host tests pass** & **live QEMU verified** (`freq=62500000Hz`, timer disarmed, `AiDaemon` received zero-copy msg `0xa101`) |
| **M3 — Energy-Aware Scheduler** *(Done)* | Shared `hal::scheduler::EnergyScheduler`, safe-point freezing, per-task wakeup budgets, deterministic UI priority (`Foreground` first) | **14/14 host tests pass** & **live QEMU verified** (`BatterySaver=1` vs `Performance=20` wakeups, `safe_point_freeze=OK`) |
| **M4 — Distributed Soft Bus & AI Daemon** *(Done)* | `hal::softbus::SoftBusRouter` (`BleWake` → `WifiDirectSession`, epoch revocation, local fallback) + `hal::ai_daemon::AiDaemon` (sleep-on-idle, memory eviction, thermal step-down) | **17/17 host tests pass** & **live QEMU verified** (`phone->laptop_npu=OK`, `disconnect_fallback=OK`, `epoch_revoke=OK`, `ai_sleep_on_idle=OK`) |
| **M5 — Native Declarative UI & Apps** *(Done)* | `hal::ui` single-codebase adaptive layout (`SingleTaskTouch` / `SplitPane` / `MultiWindow`) + capability-gated `handoff_app` | **19/19 host tests pass** & **live QEMU verified** (`adaptive_handoff(Phone:1pane->Laptop:3pane)=OK`) |
