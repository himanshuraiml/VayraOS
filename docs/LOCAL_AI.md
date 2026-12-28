# VayraOS — Local sLLM Integration Blueprint

> *Light. Connected. Local-First.*  
> Design for integrating local quantized small language models (sLLMs) into VayraOS with near-zero idle RAM, strict capability isolation, and optional phone-to-laptop offload via Sutra Link.

---

## 1. Goals & Constraints

- **0 MB idle model RAM**: Meet VayraOS's mobile idle target (`< 350 MB` total on 2–4 GB phones) by keeping zero model weights resident when AI is not in use.
- **No ambient authority**: Inference never receives unrestricted filesystem, network, or window control.
- **Hybrid across form factors**: Small INT4 models run locally on phones and low-RAM machines; larger models run on paired laptops via Sutra Link.
- **Fast hot paths stay non-LLM**: Scheduling, app preloading, memory-pressure tuning, and notification grouping use lightweight deterministic heuristics — never wake the LLM on hot OS loops.
- **Current OS limit**: Each process is currently capped at **512 MiB** and returns freed memory only on exit. This blueprint is designed to work cleanly *within* that limit from day one.

---

## 2. Architecture Overview

Following VayraOS's existing `webload` / `webscript` isolation pattern, local AI is split into two processes:

```mermaid
flowchart LR
    Apps["Apps (Editor, Terminal, Files, Agent)"] -->|IPC request| AID["aid (always-on coordinator, ~1-5 MiB)"]
    WM["Window Manager / Settings"] -->|policy, pressure, battery| AID
    AID -->|spawn on demand| AIW["aiwork (sandboxed worker, exits on idle)"]
    AID -->|optional offload| LINK["Sutra Link (paired laptop aid)"]
    MODELS["/System/models or /Documents/Models (GGUF/INT4)"] -->|read-only grant| AIW
    AIW -->|streamed tokens / result| AID
    AID -->|result / confirmation prompt| Apps
```

| Component | Lifetime | Resident RAM | Capabilities |
| :--- | :--- | :--- | :--- |
| **`aid`** | Always-on (started by `init`) | **~1–5 MiB** | IPC endpoints for apps/WM, optional Sutra Link request channel, read-only model directory metadata. **No network, no general file write.** |
| **`aiwork`** | Spawned on demand, **exits on idle** | Model + KV cache (see §4) | Read-only handle to the single selected model file + one IPC pipe to `aid`. **No files, no network, no windows.** |
| **OS Heuristics** | Inside `wm` / scheduler | Negligible | App launch tracking, memory-pressure thresholds, notification batching. |

### Why Worker-Exit Reclaim?
Because VayraOS currently returns freed heap/mapped pages to the kernel on **process exit**, terminating `aiwork` after an idle timeout immediately frees **100% of model RAM and KV cache** with zero kernel `munmap` dependency.

---

## 3. Inference Engine & Model Storage

- **Engine**: Port a minimal C inference engine (`llama.cpp` / `ggml` subset) into its own workspace crate (e.g. `ai/`), following the same build pattern used for QuickJS-ng in `script/`.
  - Reuse the existing policy prototype in [hal/src/ai_daemon.rs](file:///Users/himanshurai/project/NEW_OS/hal/src/ai_daemon.rs) (sleep-on-idle, thermal step-down, memory-pressure eviction) and agent guardrails in [hal/src/agent.rs](file:///Users/himanshurai/project/NEW_OS/hal/src/agent.rs).
  - [hal/src/slm.rs](file:///Users/himanshurai/project/NEW_OS/hal/src/slm.rs) remains useful as a host-testable INT4 reference kernel.
- **Model Storage**: GGUF/INT4 weight files live **on disk** (`/System/models/` or `/Documents/Models/`), **never** embedded inside the kernel image.
- **Integrity**: Record expected SHA-256 hashes for installed models; verify before loading in `aiwork`.
- **Quantization**: Standardize on **INT4 / Q4_K_M** to cut weight size ~4× vs FP16 and ~8× vs FP32.

---

## 4. RAM Impact & Device Tiers

Estimates assume **INT4 / Q4_K_M** quantization, runtime buffers, and modest context windows (`512–2048` tokens):

| State / Tier | Approx. Active RAM | Device Target | OS Fit Today |
| :--- | :--- | :--- | :--- |
| **Idle (`aiwork` exited)** | **~1–5 MiB** (`aid` only) | All devices | Effectively 0 MB AI RAM; preserves `< 350 MB` phone idle target. |
| **Tiny (`100–135M` INT4)** | **~100–150 MiB** | Phone / low-RAM (`512 MB–1 GB`) | Fits easily inside the **512 MiB** per-process cap. Good for classification, short rewrites, command hints. |
| **Small (`0.5B` INT4)** | **~400–500 MiB** | Phone (`2–4 GB`) / Laptop | Right at the **512 MiB** per-process cap. Good balance for summaries, explanations, and simple planning. |
| **Medium (`1.5B–1.7B` INT4)** | **~1.1–1.5 GiB** | Laptop (`4+ GB`) | **Requires raising the 512 MiB per-process cap.** Strong quality for coding/writing/agent tasks. |
| **Large (`3B` INT4)** | **~2.2–2.6 GiB** | Laptop (`4–8+ GB`) | Laptop-only; leaves ~1.4–1.8 GiB for OS and apps on a 4 GB machine. |

### Memory & Power Rules
- **Idle timeout**: Default 60s on battery, 5 min on AC (configurable in `/System/settings`, mirroring `sleep_after`).
- **Memory pressure**: Under low free RAM, `aid` immediately cancels/kills `aiwork` instead of starving the desktop or Browser.
- **Thermal step-down**: Follows `AiDaemon::thermal_policy`: throttle/fallback on high temperature, pause background AI above critical thresholds.
- **Context cap**: Default `1024–2048` tokens to keep KV cache RAM small and CPU inference responsive (especially in QEMU).

---

## 5. OS & App Integrations

### A. User-Facing Language Tasks (via `aid` → `aiwork`)
- **Editor**: Summarize selection, rewrite/polish text, fix grammar, explain code snippets.
- **Terminal**: Explain command errors, translate plain English into safe shell commands (never auto-executed).
- **Files**: Natural-language query helper / smart search over file names and previews.

### B. Hybrid Sutra Link Offload (Phone → Laptop)
- When a paired laptop is reachable on the local network and advertises a larger local model (e.g. `1.5B–3B`), `aid` on the phone may route heavy requests over the encrypted Noise channel.
- If the laptop disconnects or is unavailable, `aid` transparently falls back to the local tiny model (or reports offline).

### C. System Optimizations (Deterministic Heuristics — Not LLM)
- **Predictive app preloading**: Track simple frequency/time-of-day transition counts in `wm`.
- **Memory-pressure tuning**: Trigger Browser tab sleep and `aiwork` eviction early under low free frames.
- **Notification grouping**: Group/quiet bursts by app ID and priority rules.

---

## 6. OS Agent Safety Model

For multi-step actions across apps:

1. **Read-only vs. side-effect split**:
   - Read-only suggestions, summaries, and drafted text run without interrupting the user.
   - Any **file write, delete, rename, command execution, or external transfer** requires an **explicit confirmation dialog** showing the exact action and target path/command.
2. **Scoped capabilities**: `aid` never holds standing write access to `/Documents` or `/System`. Actions are executed by the target app or `wm` using the user's explicit approval and standard capability grants.
3. **Audit trail**: Log agent-initiated actions (approved or rejected) in a user-readable log so behavior is transparent and reversible.

---

## 7. Phased Implementation Plan

| Phase | Deliverable | Exit Criteria |
| :--- | :--- | :--- |
| **1. `aid` + `aiwork` IPC Scaffold** | Always-on `aid` daemon, on-demand `aiwork` worker, idle kill, pressure/thermal hooks, Settings toggle | Worker spawns, handles a stub prompt, exits on idle, and returns 100% of memory in QEMU. |
| **2. `ggml` / `llama.cpp` Crate** | Minimal C inference crate (matching `script/`), GGUF INT4 loader, SHA-256 check, token streaming | Loads a `~100–500M` INT4 model from `/Documents/Models` and generates tokens in QEMU. |
| **3. First App Integrations** | Editor (summarize/rewrite), Terminal (explain error / suggest command), Files (smart search) | All three work offline with zero idle model RAM after timeout. |
| **4. OS Heuristics & Memory Polish** | Lightweight preloading/grouping heuristics; optional lift of the 512 MiB cap for `1.5B–3B` laptop workers | Laptop runs a `1.5B` model smoothly; low-RAM pressure evicts `aiwork` cleanly. |
| **5. Sutra Link Offload & Agent** | Phone → laptop encrypted inference offload; confirmed multi-step agent actions | Phone offloads to laptop with seamless local fallback; destructive actions always prompt. |

---

## 8. Open Risks & Trade-offs

- **Cold-start latency**: Exiting `aiwork` guarantees 0 MB idle RAM, but waking it pays disk read + load time (slow in emulated QEMU, fast on NVMe/UFS).
- **QEMU CPU speed**: Even with `-accel hvf`, large models are compute-bound on CPU; start testing with tiny (`100–135M`) or `0.5B` models.
- **No model bundled in repo**: Users/developers supply GGUF weights locally to keep the repository and kernel binary small and fast to build.
