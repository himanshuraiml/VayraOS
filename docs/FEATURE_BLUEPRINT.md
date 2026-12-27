# VayraOS — Complete Feature Blueprint, RAM/Power Optimizations & Mindmap

> **Tagline**: *Light. Connected. Local-First.*  
> **Native App Package**: `.apx` (Adaptive Package)

## 1. Locked Design Targets

| Target | Value |
| :--- | :--- |
| **OS Model** | HarmonyOS-style native distributed microkernel (`aarch64` primary, `x86_64` secondary) |
| **Phone Minimum** | 2–4 GB RAM (**<350 MB OS idle RAM**), **2-day standby** |
| **Laptop Minimum** | 8 GB+ RAM, desktop-class multitasking when plugged in |
| **Background Policy** | **Battery**: Unified Push Daemon + instant suspend-to-compressed-RAM (`zRAM`)<br>**AC / Docked**: Full persistent multitasking |
| **AI Residency** | On-demand **mmap'd INT4 quantized SLM**, evicted first under memory pressure, offloaded to laptop NPU over Soft Bus when paired |
| **Storage & Security** | Hardware-accelerated file-based encryption + verified boot + A/B atomic updates |

---

## 2. Complete OS Feature Mindmap

```mermaid
flowchart LR
    Root["VayraOS (Phone + Laptop)"]

    Root --> P0["P0: Core OS Foundation"]
    P0 --> K["Microkernel (EL1)"]
    K --> K1["Tickless Energy Scheduler"]
    K --> K2["Stage-1 MMU (W^X, Per-Process TTBR0)"]
    K --> K3["GICv3 IRQ & Context Switch"]
    K --> K4["Capability Table & Zero-Copy IPC"]
    K --> K5["zRAM & Tiered OOM Eviction"]

    P0 --> UI["Adaptive UI & Compositor"]
    UI --> UI1["Single-Codebase Declarative UI"]
    UI --> UI2["Phone: SingleTaskTouch + Gestures"]
    UI --> UI3["Laptop: MultiWindow + KB/Trackpad"]
    UI --> UI4["Damage-Tracked Variable Refresh"]

    P0 --> SB["Distributed Soft Bus"]
    SB --> SB1["Two-Stage Discovery (BLE -> Wi-Fi Direct)"]
    SB --> SB2["Epoch-Revocable Peer Tokens"]
    SB --> SB3["App Handoff & Shared Clipboard"]
    SB --> SB4["Virtual Camera / Display / KB / NPU"]

    P0 --> Pwr["Power, Thermal & Push"]
    Pwr --> Pwr1["Unified Push Daemon (Single Socket)"]
    Pwr --> Pwr2["Battery Freeze / AC Multitask"]
    Pwr --> Pwr3["DVFS + big.LITTLE / P+E Placement"]
    Pwr --> Pwr4["Thermal Step-Down (NPU -> GPU -> CPU)"]

    Root --> P1["P1: Daily Driver"]
    P1 --> Conn["Connectivity & Telephony"]
    Conn --> C1["Wi-Fi / BLE / Cellular Modem"]
    Conn --> C2["Voice Calls / SMS / Emergency"]
    Conn --> C3["GPS / Location (Coarse -> Fine)"]

    P1 --> Media["Media, Camera & Audio"]
    Media --> M1["HW Video Decode/Encode"]
    Media --> M2["Low-Power Audio Offload DSP"]
    Media --> M3["Camera ISP & Zero-Copy Frames"]

    P1 --> Sys["System Apps & Data"]
    Sys --> S1["File-Encrypted CoW Filesystem"]
    Sys --> S2["Notifications & Quick Settings"]
    Sys --> S3["Biometrics, Lockscreen & Keystore"]
    Sys --> S4["Contacts, Calendar, Notes, Terminal"]
    Sys --> S5["Lightweight Web Engine / Browser"]

    Root --> P2["P2: Ecosystem & AI"]
    P2 --> AI["Local-First AI Daemon"]
    AI --> AI1["mmap INT4 SLM (Zero Idle Copy)"]
    AI --> AI2["Sleep-on-Idle & Pressure Eviction"]
    AI --> AI3["Phone -> Laptop NPU Offload"]
    AI --> AI4["Capability-Gated AI Agent Actions"]

    P2 --> Eco["Developer & Cloud Ecosystem"]
    Eco --> E1["Native AOT App Package Store"]
    Eco --> E2["Signed Verified Boot & A/B OTA"]
    Eco --> E3["Encrypted Cloud Sync & Backup"]
    Eco --> E4["SDK, Simulator & Wasm Plugins"]
```

---

## 3. P0 Core OS Features (Must-Have Foundation)

| Feature | Phone Behavior | Laptop Behavior | Efficient Low-RAM / Low-Power Implementation | Key Optimization |
| :--- | :--- | :--- | :--- | :--- |
| **Tickless Energy Scheduler** | Strict 1/sec background wakeup budget; E-cores only for background | Full P-core boost on AC; balanced unplugged | One-shot `ARM Generic Timer` (`CNTV_CVAL_EL0`); disarm timer when idle | Safe-point freezing (never mid-IPC) + priority inheritance for UI frames |
| **MMU & Address Spaces** | Per-process `TTBR0_EL1`, hardware W^X | Same + larger virtual pools | 4 KiB granule, lazy demand paging, copy-on-write (`CoW`) `fork`/exec | Share identical `.text`/`.rodata` pages across app instances |
| **Capability IPC & Shared Memory** | Zero-copy buffers for camera/audio/AI | Same + high-throughput compositor rings | Fixed-size `IpcRing` descriptors pointing to mapped shared pages | Eliminate kernel payload copies; batch async messages to reduce context switches |
| **Memory Manager & zRAM** | Aggressive LZ4 compression for frozen apps | Larger page cache, lower swap pressure | Bitmap/buddy frame allocator + compressed in-RAM swap pool (`zRAM`) | Evict clean page cache & idle AI weights **before** touching user apps |
| **Adaptive UI Compositor** | Single-pane touch, gesture nav, fold-aware | Multi-window, trackpad/KB, multi-monitor | Native AOT declarative layout tree (`SingleTaskTouch` / `SplitPane` / `MultiWindow`) | **Damage tracking**: redraw only dirty rectangles; drop idle refresh rate (120→10–30 Hz LTPO) |
| **Unified Push & Suspend** | Single coalesced socket; apps frozen in zRAM | Full persistent multitasking on AC power | One always-on low-power push daemon waking apps strictly on message/alarm | **Wakeup coalescing**: group background network syncs into shared radio windows |
| **Distributed Soft Bus** | BLE beacon advertising; shares camera/audio | Discovers phone; shares display, KB, NPU | Two-stage link (`BleWake` → `WifiDirectSession` on demand) + epoch revocation | Keep Wi-Fi Direct **off** until a continuity session opens; local fallback on disconnect |
| **Security & Keystore** | Verified boot, biometrics, no ambient root | Same + TPM/secure-enclave key wrapping | Hardware-accelerated AES-XTS file-based encryption + `CapabilityTable` | Enforce per-app revocable handles (`READ`, `CAMERA`, `INVOKE_AI`, `NET_OUT`) |

---

## 4. P1 Daily Driver Features (Real-World Phone & Laptop Use)

| Feature | Phone Behavior | Laptop Behavior | Efficient Low-RAM / Low-Power Implementation | Key Optimization |
| :--- | :--- | :--- | :--- | :--- |
| **Wi-Fi / BLE / Cellular** | Dual-SIM / 5G modem + Wi-Fi power save | Wi-Fi + BLE (phone hotspot tether via Soft Bus) | Isolated userspace radio server; DTIM/power-save sleep enabled by default | Batch DNS/TLS keepalives; hand off laptop internet to phone seamlessly |
| **Calls, SMS & Emergency** | Native high-priority telephony stack | Answer/send via Soft Bus from laptop | Real-time priority class exempt from `BatterySaver` freeze | Hardware audio routing directly from modem to speaker/mic without waking main CPU |
| **Location / GPS** | On-demand coarse (cell/Wi-Fi) → fine GPS | Coarse IP/Wi-Fi or paired phone GPS | Sensor fusion daemon; apps subscribe to distance/geofence events | Shut down GPS radio automatically when screen off unless navigation cap is held |
| **Camera & ISP Pipeline** | Full camera/video capture, portrait, QR | Webcam or **use phone camera over Soft Bus** | Zero-copy DMA buffers shared directly between ISP, GPU, and encoder | Clean cache/IOMMU mappings only on buffer handoff; power-gate ISP when closed |
| **Hardware Media & Audio** | Screen-off music playback, low latency | Multi-stream mixer + Bluetooth codecs | Offload MP3/AAC/H.264/HEVC/AV1 decode to dedicated DSP/VPU blocks | Never software-decode video on CPU when HW block exists (5–10× lower watts) |
| **Encrypted Filesystem** | Flash-friendly CoW FS (UFS/eMMC) | Same on NVMe + **Distributed File View** | Crash-safe journaled/CoW FS with inline hardware encryption | Async writeback coalescing reduces flash wear and keeps SSD/UFS asleep longer |
| **Notifications & Control Center** | Grouped shade, lockscreen glance | Banner toasts, synced from phone via Soft Bus | Central daemon holds text/icon payloads; **app process stays frozen** | User taps notification → lazy-thaw app straight into target route |
| **Core Productivity Apps** | Dialer, Messages, Camera, Notes, Files | Files, Notes, Terminal, Multi-tab Settings | Single-codebase native AOT binaries (zero JVM/Electron bloat) | Suspend inactive tabs/apps after idle timeout on battery |
| **Lightweight Web Engine** | Single active tab in RAM; suspend others | Multi-tab with shared GPU/network process | Sandboxed renderer process per site + shared read-only font/shader cache | Discard off-screen decoded images & freeze JS timers in hidden tabs |

---

## 5. P2 Ecosystem & AI Features

| Feature | Phone Behavior | Laptop Behavior | Efficient Low-RAM / Low-Power Implementation | Key Optimization |
| :--- | :--- | :--- | :--- | :--- |
| **Local-First AI Daemon** | On-demand **mmap INT4 SLM** (zero idle copy) | Larger local SLM/LLM + acts as NPU server | `mmap()` weights directly from flash; kernel reclaims pages automatically on pressure | **Sleep-on-idle** unload; thermal step-down (`NPU → GPU → E-core CPU → Pause`) |
| **Distributed NPU Offload** | Sends heavy prompts to paired laptop NPU | Serves queued requests on AC / idle NPU | Encrypted Soft Bus stream over zero-copy rings + `pairing_epoch` gate | Automatic fallback to local phone CPU/SLM if laptop sleeps or disconnects |
| **Capability-Gated AI Agents** | Summarize notifications, draft replies | Code/doc assistance, cross-app workflows | Structured tool calls checked against explicit user-granted capability tokens | AI never holds ambient root; destructive actions require user confirmation |
| **Native App Package Store** | Signed delta updates, A/B atomic installs | Same binary format with adaptive layout | Content-addressed shared runtime libs + binary diff updates | Only download changed blocks on cellular; schedule updates while charging |
| **Cloud Backup & Sync** | Nightly/Wi-Fi/charging-only encrypted sync | Continuous delta sync on AC | End-to-end encrypted chunks; deduplicated against local CoW snapshots | Never wake cellular radio for background backup unless user taps "Sync now" |
| **Developer SDK & Wasm** | Fast native AOT build + hot-reload preview | On-device compiler/simulator | One Rust/declarative-UI SDK + optional sandboxed Wasm/WASI plugins | Compile once for cross-device adaptive layouts (`Phone | Tablet | Laptop`) |

---

## 6. Idle Phone RAM Budget Target (<350 MB Total)

| Layer | Target Idle RAM | How We Stay Under Budget |
| :--- | :--- | :--- |
| Microkernel (text, page tables, caps, IPC) | **~18 MB** | Zero runtime bloat, static fixed-size pools |
| Core Driver Servers (Display, Input, Radio, Storage, Audio) | **~45 MB** | Isolated minimal Rust `no_std`/thin servers |
| Adaptive Compositor & Shell (Home / Lockscreen) | **~65 MB** | Shared shader/font cache, damage-tracked 1× active buffer |
| Unified Push, Soft Bus (BLE), Keystore, Notifications | **~22 MB** | Single event-driven daemon per role; sleep in `WFI` |
| AI Daemon (Idle / Sleeping) | **0 MB** *(weights mmap'd, unloaded)* | Evicted on idle; **no always-warm LLM on battery** |
| Page Cache / zRAM Headroom | **~90–140 MB** | Dynamically shrinks first under app launch |
| **Total OS Idle Footprint** | **~240–290 MB** | **Comfortably under the 350 MB target** |

---

## 7. Top 8 Golden Optimization Rules

1. **Never poll — always event-drive** (`WFI`, one-shot timers, `BLE` wake before `Wi-Fi Direct`).
2. **Coalesce wakeups** (Unified Push + batched network/disk flushes keep radios & cores asleep).
3. **Zero-copy everything hot** (camera ISP, audio, GPU scanout, IPC, and AI tensor rings).
4. **Hardware over software** (always prefer NPU/DSP/VPU/AES engines over burning CPU cores).
5. **Freeze by default on battery, persist on AC** (safe-point freezing + `zRAM` keeps resume instant).
6. **mmap AI weights, never pin them on mobile** (instant reclaim under memory pressure).
7. **Damage-track pixels & drop refresh rate** (120 Hz while scrolling, 10–30 Hz when static).
8. **Single native codebase, no JVM/Electron** (dramatically smaller RAM & battery floor vs. Android/desktop web wrappers).
