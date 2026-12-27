//! NEW_OS bare-metal `aarch64` (ARM64) microkernel entry point.
//!
//! HarmonyOS-style native distributed microkernel skeleton for mobile & laptop:
//! - ARM64 boot stub (`boot.S`) with secondary-core parking & `.bss` zeroing
//! - PL011 UART serial logging (QEMU `virt` @ `0x0900_0000`)
//! - EL1 exception vector table (`VBAR_EL1`)
//! - Isolated, preemptively scheduled EL0 processes (`proc.rs`)
//! - Tickless, energy-aware scheduler policy

#![no_std]
#![no_main]

extern crate alloc;

mod aa_font;
mod blk;
mod console;
mod gic;
mod gpu;
mod input;
mod interrupts;
mod kalloc;
mod lock;
mod mmu;
mod proc;
mod serial;
mod shell;
mod smp;
mod syscall;
mod timer;
mod virtio;
mod virtqueue;

use core::panic::PanicInfo;
use new_os_abi::caps::CapabilityTable;
use new_os_abi::ipc::IpcRing;
use new_os_abi::{
    AiBackend, AiInferenceRequest, CrossDeviceCapability, DeviceClass, DistributedServiceKind,
    IpcMessageHeader, MemoryPressure, PowerProfile, Rights,
};
use new_os_hal::agent::{AgentAction, AgentDecision};
use new_os_hal::ai_daemon::{AiDaemon, AiDaemonState};
use new_os_hal::apps::SystemApp;
use new_os_hal::apx::ApxManifest;
use new_os_hal::audio::{AudioPath, AudioSession};
use new_os_hal::buddy::BuddyArena;
use new_os_hal::camera::permit_virtual_camera;
use new_os_hal::compositor::{DamageRect, DamageTracker};
use new_os_hal::dtb::{dtb_total_size, parse_cpus, parse_memory_region, psci_uses_smc, DtbError};
use new_os_hal::image_hdr::{Arm64ImageHeader, IMAGE_HEADER_LEN};
use new_os_hal::keystore::{SessionKey, TAG_LEN};
use new_os_hal::net::{DnsCache, EthHeader, ETHERTYPE_SOFTBUS};
use new_os_hal::notif::{Notification, NotificationCenter};
use new_os_hal::ota::{AbBootState, BootSlot};
use new_os_hal::psci::{select_dvfs, DvfsLevel};
use new_os_hal::push::{PowerSource, PushEvent, PushUrgency, UnifiedPushDaemon};
use new_os_hal::scheduler::{EnergyScheduler, TaskClass, TaskState};
use new_os_hal::slm::{dot_int4_i8, pack_int4};
use new_os_hal::softbus::{AiDispatchOutcome, SoftBusRouter};
use new_os_hal::sync_policy::SyncConditions;
use new_os_hal::telephony::TelephonyEvent;
use new_os_hal::ui::{handoff_app, AdaptiveLayout, AppHandoffState, AppViewSpec, LayoutMode, Viewport};
use new_os_hal::web::WebTabManager;
use new_os_hal::zram::{classify_pressure, compress_rle, next_eviction_target, EvictionTarget};
use new_os_hal::{SerialPort, TicklessTimer};

use new_os_hal::frames::PAGE_SIZE;

use crate::console::Console;
use crate::serial::{kprintln, Pl011Serial};
use crate::timer::ArmGenericTimer;

core::arch::global_asm!(include_str!("boot.S"));

/// What the device tree tells us about the machine.
struct Machine {
    ram_end: usize,
    dtb: (usize, usize),
    cpus: [u64; smp::MAX_CPUS],
    cpu_count: usize,
    psci_smc: Option<bool>,
}

fn discover_machine(boot_ptr: usize) -> Result<Machine, DtbError> {
    const MAX_DTB: usize = 2 * 1024 * 1024;
    // QEMU leaves `x0` empty for ELF kernels but still places the DTB at the start of RAM.
    let addr = if boot_ptr == 0 { mmu::RAM_BASE } else { boot_ptr };
    if addr % 8 != 0 || !mmu::map_firmware_table(addr) {
        return Err(DtbError::NullPointer);
    }
    let header = unsafe { core::slice::from_raw_parts(addr as *const u8, 40) };
    let size = dtb_total_size(header)?;
    if size > MAX_DTB {
        return Err(DtbError::Truncated);
    }
    let dtb = unsafe { core::slice::from_raw_parts(addr as *const u8, size) };
    let ram = parse_memory_region(dtb)?;
    kprintln!("[boot] DTB memory: base={:#x} size={:#x}", ram.base, ram.size);
    let mut cpus = [0; smp::MAX_CPUS];
    Ok(Machine {
        ram_end: ram.base.saturating_add(ram.size) as usize,
        dtb: (addr, addr + size),
        cpu_count: parse_cpus(dtb, &mut cpus)?,
        cpus,
        psci_smc: psci_uses_smc(dtb)?,
    })
}

#[no_mangle]
pub extern "C" fn kernel_main(dtb_ptr: usize) -> ! {
    unsafe { smp::init_boot_cpu() };
    // 1. Initialize PL011 debug serial output (QEMU `virt` UART0 @ 0x0900_0000).
    let mut serial = unsafe { Pl011Serial::init() };
    serial.write_str("VayraOS v0.1.0 — Light. Connected. Local-First. (aarch64)\n");
    serial.write_str("[boot] PL011 UART ready\n");

    // 2. Install ARM64 EL1 exception vector table (VBAR_EL1) with fault diagnostics.
    unsafe { interrupts::init_vectors() };
    serial.write_str("[boot] EL1 exception vectors installed\n");

    // 2.5 Enable ARM64 Stage-1 MMU (4 KiB granule, 39-bit VA) + D/I caches.
    unsafe { mmu::init_and_enable() };
    serial.write_str("[boot] MMU & caches enabled (SCTLR_EL1.M=");
    serial.write_dec_u64(if mmu::is_enabled() { 1 } else { 0 });
    serial.write_str(", kernel memory hidden from EL0)\n");

    // 3. Discover physical RAM dynamically from DTB and guard `__kernel_end`.
    serial.write_str("[boot] incoming dtb_ptr=");
    serial.write_hex_u64(dtb_ptr as u64);
    serial.write_str("\n");
    let alloc_base = (mmu::kernel_end() + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    let machine = discover_machine(dtb_ptr).unwrap_or_else(|e| {
        kprintln!("[boot] DTB unusable ({:?}); assuming one CPU and 16 MiB of free RAM", e);
        Machine {
            ram_end: alloc_base + 16 * 1024 * 1024,
            dtb: (0, 0),
            cpus: [0; smp::MAX_CPUS],
            cpu_count: 0,
            psci_smc: None,
        }
    });
    let ram_end = machine.ram_end.min(mmu::RAM_LIMIT) & !(mmu::BLOCK - 1);
    mmu::map_ram(alloc_base, ram_end);
    unsafe { proc::init_memory(alloc_base, ram_end, machine.dtb) };
    let (free, total) = proc::memory();
    kprintln!("[boot] kernel_end={:#x} free={} KiB of {} KiB", alloc_base, free / 1024, total / 1024);

    // 4. Initialize ARM64 Generic Timer (tickless one-shot mode).
    let mut timer = ArmGenericTimer::init();
    serial.write_str("[boot] ARM Generic Timer freq=");
    serial.write_dec_u64(timer.freq_hz());
    serial.write_str("Hz now_ns=");
    serial.write_dec_u64(timer.now_ns());
    serial.write_str("\n");

    // 5. Initialize tickless, energy-aware scheduler in Balanced mode.
    let mut sched = EnergyScheduler::new(PowerProfile::Balanced);
    let _ = sched.spawn(1, TaskClass::KernelService);
    let _ = sched.spawn(2, TaskClass::AiDaemon); // sleeps until invoked via IPC / Soft Bus
    let _ = sched.spawn(3, TaskClass::Foreground); // UI task
    let _ = sched.spawn(4, TaskClass::Background); // background sync task
    timer.set_next_deadline_ns(sched.next_timer_deadline_ns());
    serial.write_str("[boot] energy-aware scheduler ready (tickless, timer disarmed)\n");

    // 6. M3 power profile, wakeup budget & safe-point freezing verification.
    if let Some(next_id) = sched.pick_next_task() {
        serial.write_str("[sched] UI priority picked task=");
        serial.write_dec_u64(next_id as u64);
        serial.write_str(" (Foreground)\n");
    }

    // Hold IPC open on background task 4, switch to BatterySaver, test 20 wakeups.
    sched.begin_ipc(4);
    sched.set_profile(PowerProfile::BatterySaver);
    let mut bat_wakeups = 0u64;
    for _ in 0..20 {
        if sched.record_wakeup(4) {
            bat_wakeups += 1;
        }
    }
    let stayed_ready_mid_ipc = sched.task_state(4) == Some(TaskState::Ready);
    sched.complete_ipc(4);
    let froze_at_safe_point = sched.task_state(4) == Some(TaskState::Frozen);

    // Switch to Performance (AC/laptop plugged in) and test 20 wakeups.
    sched.reset_wakeup_window();
    sched.set_profile(PowerProfile::Performance);
    let mut perf_wakeups = 0u64;
    for _ in 0..20 {
        if sched.record_wakeup(4) {
            perf_wakeups += 1;
        }
    }
    serial.write_str("[sched] wakeups(20 req): BatterySaver=");
    serial.write_dec_u64(bat_wakeups);
    serial.write_str(" Performance=");
    serial.write_dec_u64(perf_wakeups);
    serial.write_str(" safe_point_freeze=");
    serial.write_str(if stayed_ready_mid_ipc && froze_at_safe_point {
        "OK\n"
    } else {
        "FAIL\n"
    });

    // 7. M2 capability-gated zero-copy IPC self-test: KernelService -> AiDaemon.
    let mut caps: CapabilityTable<8> = CapabilityTable::new();
    let ai_root = caps.insert(2, Rights::INVOKE_AI.union(Rights::MAP_SHMEM));
    let mut ring: IpcRing<4> = IpcRing::new();
    if let Some(root) = ai_root {
        if let Some(ai_cap) = caps.derive(root, Rights::INVOKE_AI) {
            if caps.check(ai_cap, Rights::INVOKE_AI).is_some() {
                let _ = ring.push(IpcMessageHeader {
                    tag: 0xA1_01,
                    payload_len: 128,
                    sender_cap: ai_cap.0,
                    shmem_offset: 0x4000,
                });
            }
        }
    }
    if let Some(msg) = ring.pop() {
        serial.write_str("[ipc] AiDaemon received zero-copy msg tag=");
        serial.write_hex_u64(msg.tag as u64);
        serial.write_str(" shmem_offset=");
        serial.write_hex_u64(msg.shmem_offset);
        serial.write_str("\n");
    }

    // 8. M4 Distributed Soft Bus & AI Daemon live self-test.
    let mut bus = SoftBusRouter::new();
    let laptop_id: u64 = 0x0A97_0001;
    let _ = bus.register_peer(laptop_id, DeviceClass::Laptop, true);
    let _ = bus.open_session(laptop_id);
    let token = CrossDeviceCapability {
        peer_device_id: laptop_id,
        pairing_epoch: 1,
        peer_class: DeviceClass::Laptop,
        service: DistributedServiceKind::NpuCompute,
        _reserved: [0; 2],
        rights: Rights::INVOKE_AI,
    };
    let remote_ok = matches!(
        bus.dispatch_ai_request(token),
        AiDispatchOutcome::RemoteNpu { .. }
    );
    bus.disconnect_peer(laptop_id);
    let fallback_ok = matches!(
        bus.dispatch_ai_request(token),
        AiDispatchOutcome::LocalFallback {
            backend: AiBackend::Cpu
        }
    );
    let _ = bus.revoke_peer(laptop_id);
    let _ = bus.open_session(laptop_id);
    let revoke_ok = bus.dispatch_ai_request(token) == AiDispatchOutcome::Denied;

    let mut ai = AiDaemon::new();
    let req = AiInferenceRequest {
        model_id: 7,
        backend: AiBackend::Auto,
        allow_cloud_fallback: false,
        _reserved: [0; 2],
        input_offset: 0x4000,
        input_len: 128,
        max_output_tokens: 64,
    };
    let _ = ai.handle_request(&req, PowerProfile::Balanced, 45);
    let slept_ok = ai.on_idle_tick(5_000, 5_000, PowerProfile::Balanced, MemoryPressure::Normal)
        && ai.state() == AiDaemonState::Sleeping;

    serial.write_str("[softbus] phone->laptop_npu=");
    serial.write_str(if remote_ok { "OK" } else { "FAIL" });
    serial.write_str(" disconnect_fallback=");
    serial.write_str(if fallback_ok { "OK" } else { "FAIL" });
    serial.write_str(" epoch_revoke=");
    serial.write_str(if revoke_ok { "OK" } else { "FAIL" });
    serial.write_str(" ai_sleep_on_idle=");
    serial.write_str(if slept_ok { "OK\n" } else { "FAIL\n" });

    // 9. M5 Native declarative adaptive UI & cross-device app handoff self-test.
    let app_spec = AppViewSpec {
        app_id: 100,
        supports_inspector: true,
    };
    let phone_vp = Viewport {
        device_class: DeviceClass::Phone,
        width_px: 390,
        height_px: 844,
        touch_primary: true,
    };
    let laptop_vp = Viewport {
        device_class: DeviceClass::Laptop,
        width_px: 1440,
        height_px: 900,
        touch_primary: false,
    };
    let phone_layout = AdaptiveLayout::resolve(app_spec, phone_vp);
    let handoff_token = CrossDeviceCapability {
        peer_device_id: laptop_id,
        pairing_epoch: 1,
        peer_class: DeviceClass::Laptop,
        service: DistributedServiceKind::AppHandoff,
        _reserved: [0; 2],
        rights: Rights::READ.union(Rights::WRITE),
    };
    let handoff_state = AppHandoffState {
        app_id: 100,
        route_id: 3,
        draft_len: 56,
        scroll_offset_px: 240,
    };
    let handoff_ok = matches!(
        handoff_app(app_spec, laptop_vp, handoff_state, handoff_token, 1),
        Ok(res)
            if phone_layout.mode == LayoutMode::SingleTaskTouch
                && res.target_layout.mode == LayoutMode::MultiWindow
                && res.target_layout.panes == 3
                && res.preserved_state.scroll_offset_px == 240
    );
    serial.write_str("[ui] adaptive_handoff(Phone:1pane->Laptop:3pane)=");
    serial.write_str(if handoff_ok { "OK\n" } else { "FAIL\n" });

    // 10. Step 2: Initialize GICv3, arm one-shot tickless timer (+50 ms), and wake from WFI.
    unsafe { gic::init() };
    let wake_at = timer.now_ns().saturating_add(50_000_000);
    timer.set_next_deadline_ns(Some(wake_at));
    serial.write_str("[gic] GICv3 online; armed 50ms one-shot timer PPI 27, sleeping in WFI...\n");
    unsafe {
        core::arch::asm!("msr daifclr, #2; wfi", options(nomem, nostack, preserves_flags));
    }
    serial.write_str("[gic] timer_irq_count=");
    serial.write_dec_u64(interrupts::timer_irq_count());
    serial.write_str(" (one-shot disarmed, re-entering deep WFI)\n");

    // 10.5 Step 4 & 5: Scan VirtIO MMIO bus, init VirtIO-Net v2 & VirtIO-GPU v2,
    //       and run live two-VM Soft Bus handoff (Phone mac=...:01 -> Laptop mac=...:02).
    let mut net_base: Option<usize> = None;
    let mut net_mac = [0u8; 6];
    let mut gpu_base: Option<usize> = None;
    let mut state_disk: Option<blk::Disk> = None;
    let mut file_disk: Option<blk::Disk> = None;
    let mut input_irqs = 0;

    let virtio_count = unsafe {
        virtio::scan(|dev| {
            serial.write_str("[virtio] found ");
            serial.write_str(dev.kind.name());
            serial.write_str(" v");
            serial.write_dec_u64(dev.version as u64);
            serial.write_str(" @ ");
            serial.write_hex_u64(dev.base as u64);
            serial.write_str("\n");
            virtio::enable_irq(dev.base);
            if dev.kind == virtio::VirtioDeviceKind::Blk && dev.version == 2 {
                if let Some(mut disk) = blk::Disk::init(dev.base) {
                    let for_files = holds_files(&mut disk);
                    let role = if for_files { "files" } else { "desktop state" };
                    kprintln!("[virtio-blk] {} KiB disk for {}", disk.sectors / 2, role);
                    let slot = if for_files { &mut file_disk } else { &mut state_disk };
                    if slot.is_none() {
                        *slot = Some(disk);
                    } else {
                        kprintln!("[virtio-blk] ignored: only one disk for {}", role);
                    }
                }
            }
            if dev.kind == virtio::VirtioDeviceKind::Net && dev.version == 2 {
                if let Some(info) = virtio::init_net_v2(dev.base) {
                    net_base = Some(dev.base);
                    net_mac = info.mac;
                    serial.write_str("[virtio-net] DRIVER_OK qsize=");
                    serial.write_dec_u64(info.queue_size as u64);
                    serial.write_str(" mac=");
                    for (i, b) in info.mac.iter().enumerate() {
                        if i > 0 {
                            serial.write_str(":");
                        }
                        const HEX: &[u8; 16] = b"0123456789abcdef";
                        serial.write_byte(HEX[(b >> 4) as usize]);
                        serial.write_byte(HEX[(b & 0xF) as usize]);
                    }
                    serial.write_str("\n");
                }
            }
            if dev.kind == virtio::VirtioDeviceKind::Gpu && dev.version == 2 {
                if gpu::init_gpu_v2(dev.base) {
                    gpu_base = Some(dev.base);
                    serial.write_str("[virtio-gpu] scanout ready\n");
                }
            }
            if dev.kind == virtio::VirtioDeviceKind::Input && dev.version == 2 {
                if let Some(slot) = input::init_input_v2(dev.base) {
                    input_irqs |= virtio::irq_bit(dev.base);
                    serial.write_str("[virtio-input] device ready slot=");
                    serial.write_dec_u64(slot as u64);
                    serial.write_str("\n");
                }
            }
        })
    };
    serial.write_str("[virtio] total attached devices=");
    serial.write_dec_u64(virtio_count as u64);
    serial.write_str("\n");

    // Live cross-VM ENCRYPTED Ethernet Soft Bus handoff + GPU UI rendering based on MAC last byte.
    const SOFTBUS_ETHERTYPE: [u8; 2] = [0x88, 0xB5];
    const SESSION_KEY_BYTES: [u8; 16] = [
        0x56, 0x61, 0x79, 0x72, 0x61, 0x4F, 0x53, 0x21, 0x91, 0xA2, 0xB3, 0xC4, 0xD5, 0xE6, 0xF7,
        0x08,
    ];
    let session_key = SessionKey::new(SESSION_KEY_BYTES, 1);

    // Phase 1 Sprints 1–5 live kernel verification summary.
    let mut buddy = BuddyArena::new(alloc_base, 16);
    let b1 = buddy.alloc_order(1).unwrap_or(0);
    let b2 = buddy.alloc_order(1).unwrap_or(0);
    let buddy_ok = buddy.free_frame(b1) && buddy.free_frame(b2) && buddy.alloc_order(2) == Some(b1);

    let mut page = [0u8; 64];
    page[32] = 0x42;
    let mut zbuf = [0u8; 32];
    let zram_ok = compress_rle(&page, &mut zbuf).is_some_and(|n| n < 16)
        && next_eviction_target(classify_pressure(80, 100), true, true, true)
            == EvictionTarget::IdleAiWeights;

    let mut push = UnifiedPushDaemon::new(PowerSource::Battery);
    let push_ok = !push.enqueue(PushEvent {
        target_app_id: 10,
        urgency: PushUrgency::Coalesced,
    }) && push.enqueue(PushEvent {
        target_app_id: 99,
        urgency: PushUrgency::RealTime,
    }) && push.flush_batch() == 1;

    let mut dmg = DamageTracker::new(640, 480);
    dmg.mark_dirty(DamageRect {
        x: 120,
        y: 80,
        width: 2,
        height: 16,
    });
    let dmg_ok = dmg.take_dirty().is_some_and(|r| dmg.damage_percent(r) == 0);

    serial.write_str("[phase1] buddy=");
    serial.write_str(if buddy_ok { "OK" } else { "FAIL" });
    serial.write_str(" zram=");
    serial.write_str(if zram_ok { "OK" } else { "FAIL" });
    serial.write_str(" push=");
    serial.write_str(if push_ok { "OK" } else { "FAIL" });
    serial.write_str(" damage_lt1pct=");
    serial.write_str(if dmg_ok { "OK\n" } else { "FAIL\n" });

    // Phase 2 (Sprints 7–14) live kernel verification summary.
    let mut dns: DnsCache<2> = DnsCache::new();
    dns.insert(1, [10, 0, 2, 2], 10, 60);
    let mut eth_buf = [0u8; 20];
    let hdr = EthHeader {
        dst: [0xFF; 6],
        src: net_mac,
        ethertype: ETHERTYPE_SOFTBUS,
    };
    let net_ok = hdr.encode(&mut eth_buf) && dns.lookup(1, 20) == Some([10, 0, 2, 2]);
    let call_ok = TelephonyEvent::IncomingVoiceCall.bypasses_battery_freeze();
    let audio_ok = (AudioSession {
        sample_rate_hz: 48_000,
        channels: 2,
        screen_on: false,
        playing: true,
    })
    .active_path()
        == Some(AudioPath::LowPowerDspOffload);
    let cam_cap = CrossDeviceCapability {
        peer_device_id: laptop_id,
        pairing_epoch: 1,
        peer_class: DeviceClass::Laptop,
        service: DistributedServiceKind::Camera,
        _reserved: [0; 2],
        rights: Rights::READ,
    };
    let cam_ok = permit_virtual_camera(cam_cap, 1);
    let mut nc: NotificationCenter<2> = NotificationCenter::new();
    let notif_ok = nc.post(Notification {
        id: 1,
        app_id: 3,
        route_id: 2,
        urgent: false,
    }) && nc.tap(1) == Some((3, 2));
    let apps_ok = SystemApp::Notes.layout_for(laptop_vp).panes == 3;
    let mut web: WebTabManager<6> = WebTabManager::new();
    for i in 0..6 {
        let _ = web.open_tab(i);
    }
    let web_ok = web.background_ram_kb() <= 25 * 1024;

    serial.write_str("[phase2] net=");
    serial.write_str(if net_ok { "OK" } else { "FAIL" });
    serial.write_str(" call=");
    serial.write_str(if call_ok { "OK" } else { "FAIL" });
    serial.write_str(" audio=");
    serial.write_str(if audio_ok { "OK" } else { "FAIL" });
    serial.write_str(" cam=");
    serial.write_str(if cam_ok { "OK" } else { "FAIL" });
    serial.write_str(" notif=");
    serial.write_str(if notif_ok { "OK" } else { "FAIL" });
    serial.write_str(" apps=");
    serial.write_str(if apps_ok { "OK" } else { "FAIL" });
    serial.write_str(" web=");
    serial.write_str(if web_ok { "OK\n" } else { "FAIL\n" });

    // Phase 3 (Sprints 15–20) live kernel verification summary.
    let slm_ok = dot_int4_i8(&[pack_int4(2, -3), pack_int4(7, -8)], &[10, 4, 2, -1]) == 30;
    let agent_ok = AgentAction::SendSms.authorize(Rights::INVOKE_AI.union(Rights::NET_OUT), false)
        == AgentDecision::RequiresUserConfirmation;
    let mut ota = AbBootState::initial();
    ota.stage_update();
    let _ = ota.on_boot_attempt();
    let _ = ota.on_boot_attempt();
    let _ = ota.on_boot_attempt();
    let ota_ok = ota.on_boot_attempt() == BootSlot::A;
    let apx_payload = b"vayraos-apx-v1";
    let apx_ok = ApxManifest::sign(100, 1, Rights::READ, apx_payload).verify(apx_payload);
    let sync_ok = !(SyncConditions {
        on_wifi: false,
        is_charging: true,
        user_forced: false,
    })
    .allow_cloud_sync();

    serial.write_str("[phase3] int4_slm=");
    serial.write_str(if slm_ok { "OK" } else { "FAIL" });
    serial.write_str(" agent_guard=");
    serial.write_str(if agent_ok { "OK" } else { "FAIL" });
    serial.write_str(" ab_ota=");
    serial.write_str(if ota_ok { "OK" } else { "FAIL" });
    serial.write_str(" apx_sig=");
    serial.write_str(if apx_ok { "OK" } else { "FAIL" });
    serial.write_str(" cloud_sync=");
    serial.write_str(if sync_ok { "OK\n" } else { "FAIL\n" });

    // Phase 4 (Sprints 21–24) live kernel verification summary.
    let mut img_hdr = [0u8; IMAGE_HEADER_LEN];
    Arm64ImageHeader {
        text_offset: 0x80000,
        image_size: 0x200000,
        flags: 0,
    }
    .encode(&mut img_hdr);
    let hdr_ok = Arm64ImageHeader::has_valid_magic(&img_hdr);
    let dvfs_ok = select_dvfs(PowerProfile::Performance, 85) == DvfsLevel::UltraLow;
    serial.write_str("[phase4] arm64_img_hdr=");
    serial.write_str(if hdr_ok { "OK" } else { "FAIL" });
    serial.write_str(" psci_dvfs=");
    serial.write_str(if dvfs_ok { "OK" } else { "FAIL" });
    serial.write_str(" release=v1.0-prototype\n");

    // From here on this boot context is the "desktop" task, sharing the CPU with programs.
    proc::start();
    if let Some(use_smc) = machine.psci_smc {
        smp::start_secondaries(&machine.cpus[..machine.cpu_count], use_smc);
    }
    kprintln!("[smp] {} CPU(s) running", proc::cpu_count());
    unsafe { serial::enable_input() };
    let started = if cfg!(feature = "selftest") {
        proc::spawn_selftest(file_disk)
    } else {
        proc::spawn_init(file_disk)
    };
    if let Err(e) = started {
        kprintln!("[proc] could not start the first program: {:?}", e);
    }
    let mut console = Console::new();

    if net_mac[5] == 0x01 {
        // Phone VM: render 1-pane Phone UI on GPU, then broadcast ENCRYPTED handoff frame.
        if let Some(gb) = gpu_base {
            let ok = unsafe { gpu::render_and_flush(gb, phone_layout) };
            serial.write_str("[virtio-gpu] Phone 1-pane UI flushed=");
            serial.write_str(if ok { "OK\n" } else { "FAIL\n" });
        }
        if let Some(nb) = net_base {
            let mut plain = [0u8; 12];
            plain[0..4].copy_from_slice(&handoff_state.app_id.to_le_bytes());
            plain[4..6].copy_from_slice(&handoff_state.route_id.to_le_bytes());
            plain[6..8].copy_from_slice(&handoff_state.draft_len.to_le_bytes());
            plain[8..12].copy_from_slice(&handoff_state.scroll_offset_px.to_le_bytes());

            let mut frame = [0u8; 60];
            frame[0..6].copy_from_slice(&[0xFF; 6]); // Broadcast dst
            frame[6..12].copy_from_slice(&net_mac); // Src MAC
            frame[12..14].copy_from_slice(&SOFTBUS_ETHERTYPE);
            let sealed_len = session_key.seal(&plain, &mut frame[14..]).unwrap_or(0);
            let target = timer.now_ns().saturating_add(400_000_000);
            while timer.now_ns() < target {
                core::hint::spin_loop();
            }
            let sent = sealed_len == 12 + TAG_LEN && unsafe { virtio::net_send_frame(nb, &frame) };
            serial.write_str("[softbus-net] Phone TX ENCRYPTED EtherType=0x88b5 sent=");
            serial.write_str(if sent { "OK\n" } else { "FAIL\n" });
        }
    } else if net_mac[5] == 0x02 {
        // Laptop VM: render the minimal interactive VayraOS Desktop Shell immediately!
        let mut desktop = shell::DesktopShell::new();
        if let Some(disk) = &mut state_disk {
            let mut s0 = [0u8; blk::SECTOR_SIZE];
            let mut s1 = [0u8; blk::SECTOR_SIZE];
            let read = disk.read_sector(0, &mut s0) && disk.read_sector(1, &mut s1);
            if read && desktop.decode_state_sector(&s0, &s1) {
                serial.write_str("[disk] restored persistent state gen=");
                serial.write_dec_u64(desktop.disk_gen);
                serial.write_str("\n");
            } else {
                let saved = save_state(&mut desktop, disk);
                serial.write_str("[disk] formatted new A/B state=");
                serial.write_str(if saved { "OK\n" } else { "FAIL\n" });
            }
        }
        if let Some(gb) = gpu_base {
            let ok = unsafe { desktop.render(gb, &console) };
            unsafe { gpu::update_cursor(gb, gpu::FB_WIDTH / 2, gpu::FB_HEIGHT / 2, false) };
            serial.write_str("[shell] VayraOS Desktop Shell rendered=");
            serial.write_str(if ok { "OK\n" } else { "FAIL\n" });
        }

        serial.write_str("[softbus-net] Laptop listening for ENCRYPTED EtherType=0x88b5...\n");
        let wake_on = input_irqs | net_base.map_or(0, virtio::irq_bit) | CONSOLE_EVENTS;
        let mut rx = [0u8; virtio::NET_BUF_SIZE];

        // Live interactive Desktop Shell mouse + keyboard event loop!
        if let Some(gb) = gpu_base {
            serial.write_str("[virtio-input] interactive mouse + keyboard active!\n");
            let mut cx: i32 = (gpu::FB_WIDTH / 2) as i32;
            let mut cy: i32 = (gpu::FB_HEIGHT / 2) as i32;
            let mut clicked = false;
            let mut shift = false;
            let mut ctrl = false;
            let mut last_render = 0;
            let mut ui_changed = false;
            loop {
                let mut cursor_changed = false;
                let more_output = console.poll();
                while let Some(n) =
                    net_base.and_then(|nb| unsafe { virtio::net_poll_rx(nb, &mut rx) })
                {
                    receive_handoff(&session_key, &rx[..n]);
                }
                while let Some(ev) = unsafe { input::poll_any_event() } {
                    match ev.event_type {
                        input::EV_ABS => {
                            if ev.code == input::ABS_X {
                                cx = ((ev.value as u64 * gpu::FB_WIDTH as u64) / 32768) as i32;
                                cursor_changed = true;
                            } else if ev.code == input::ABS_Y {
                                cy = ((ev.value as u64 * gpu::FB_HEIGHT as u64) / 32768) as i32;
                                cursor_changed = true;
                            }
                        }
                        input::EV_REL => {
                            let delta = ev.value as i32;
                            if ev.code == input::REL_X {
                                cx = (cx + delta).clamp(0, (gpu::FB_WIDTH - 1) as i32);
                                cursor_changed = true;
                            } else if ev.code == input::REL_Y {
                                cy = (cy + delta).clamp(0, (gpu::FB_HEIGHT - 1) as i32);
                                cursor_changed = true;
                            }
                        }
                        input::EV_KEY => {
                            if ev.code == input::BTN_LEFT {
                                let down = ev.value != 0;
                                if down && !clicked && desktop.on_click(cx as u32, cy as u32) {
                                    ui_changed = true;
                                }
                                clicked = down;
                                cursor_changed = true;
                            } else if ev.code == input::KEY_LSHIFT || ev.code == input::KEY_RSHIFT {
                                shift = ev.value != 0;
                            } else if ev.code == input::KEY_LCTRL || ev.code == input::KEY_RCTRL {
                                ctrl = ev.value != 0;
                            } else if ev.value != 0 {
                                let terminal = desktop.terminal_focused();
                                let key = match ev.code {
                                    input::KEY_BACKSPACE => Some(8u8),
                                    input::KEY_ENTER => Some(10u8),
                                    input::KEY_ESC => Some(27u8),
                                    input::KEY_PAGE_UP | input::KEY_PAGE_DOWN if terminal => {
                                        let up = ev.code == input::KEY_PAGE_UP;
                                        desktop.scroll_terminal(if up { 12 } else { -12 });
                                        ui_changed = true;
                                        None
                                    }
                                    other => input::keycode_to_ascii(other, shift),
                                };
                                match key {
                                    Some(ch) if terminal => {
                                        desktop.scroll_terminal(0);
                                        // Ctrl-A is 1, Ctrl-B is 2, and so on.
                                        let letter = ch.is_ascii_alphabetic();
                                        console.key(if ctrl && letter { ch & 0x1F } else { ch });
                                    }
                                    Some(ch) if !ctrl => ui_changed |= desktop.on_key(ch),
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if ui_changed && desktop.state_dirty {
                    if let Some(disk) = &mut state_disk {
                        if !save_state(&mut desktop, disk) {
                            kprintln!("[disk] saving desktop state FAILED");
                        }
                    }
                }
                if core::mem::take(&mut console.changed) {
                    ui_changed |= desktop.terminal_focused();
                }
                // Drawing is slow, so fast output only shows up every few frames.
                let since_render = timer.now_ns().saturating_sub(last_render);
                if ui_changed && since_render >= FRAME_NS {
                    let _ = unsafe { desktop.render(gb, &console) };
                    unsafe { gpu::update_cursor(gb, cx as u32, cy as u32, clicked) };
                    last_render = timer.now_ns();
                    ui_changed = false;
                } else if cursor_changed {
                    unsafe { gpu::update_cursor(gb, cx as u32, cy as u32, clicked) };
                } else if ui_changed && !more_output {
                    proc::wait_devices(wake_on, FRAME_NS - since_render);
                } else if !more_output {
                    proc::wait_devices(wake_on, u64::MAX);
                }
            }
        }
    }

    kprintln!("[boot] no interactive desktop; console on the serial port");
    loop {
        if !console.poll() {
            proc::wait_devices(CONSOLE_EVENTS, u64::MAX);
        }
    }
}

const CONSOLE_EVENTS: u64 = proc::EVENT_SERIAL | proc::EVENT_CONSOLE;
/// Shortest time between two full redraws.
const FRAME_NS: u64 = 40_000_000;

/// Decides what a disk is for. One that holds saved desktop state always stays that.
fn holds_files(disk: &mut blk::Disk) -> bool {
    let mut first = [0; blk::SECTOR_SIZE];
    let readable = disk.read_sector(0, &mut first);
    let has_state = shell::DesktopShell::is_state_sector(&first);
    readable && !has_state && disk.sectors >= blk::MIN_FS_SECTORS
}

/// Logs an app handoff sent by the phone; ignores every other frame.
fn receive_handoff(key: &SessionKey, frame: &[u8]) {
    let mut plain = [0u8; 12];
    if frame.len() < 14 + 12 + TAG_LEN
        || frame[12..14] != ETHERTYPE_SOFTBUS.to_be_bytes()
        || key.open(&frame[14..14 + 12 + TAG_LEN], &mut plain).is_none()
    {
        return;
    }
    kprintln!(
        "[softbus-net] Laptop RX AUTH+DECRYPT ok app_id={} route={} draft={} scroll={}",
        u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]),
        u16::from_le_bytes([plain[4], plain[5]]),
        u16::from_le_bytes([plain[6], plain[7]]),
        u32::from_le_bytes([plain[8], plain[9], plain[10], plain[11]]),
    );
}

/// Writes the desktop state to the older of the two disk slots, so a failed write
/// never destroys the last good copy.
fn save_state(desktop: &mut shell::DesktopShell, disk: &mut blk::Disk) -> bool {
    let mut sector = [0u8; blk::SECTOR_SIZE];
    let slot = desktop.encode_state_sector(&mut sector);
    let ok = disk.write_sector(slot, &sector);
    if ok {
        desktop.mark_saved(slot);
    }
    ok
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe { core::arch::asm!("msr daifset, #0xf", options(nomem, nostack)) };
    serial::enter_panic();
    proc::halt_other_cpus();
    kprintln!("\n[PANIC] {}", info);
    loop {
        unsafe { core::arch::asm!("wfe", options(nomem, nostack)) };
    }
}
