//! The VayraOS kernel: isolated programs that share the CPUs, and talk through messages.
//!
//! Everything that depends on the kind of computer is in `arch`.

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod console;
mod kalloc;
mod lock;
mod proc;
mod serial;
mod syscall;

use alloc::vec::Vec;
use core::panic::PanicInfo;
use new_os_abi::caps::CapabilityTable;
use new_os_abi::ipc::IpcRing;
use new_os_abi::syscall::MAX_MESSAGE;
use new_os_abi::{
    AiBackend, AiInferenceRequest, CrossDeviceCapability, DeviceClass, DistributedServiceKind,
    IpcMessageHeader, MemoryPressure, PowerProfile, Rights,
};
use new_os_hal::agent::{AgentAction, AgentDecision};
use new_os_hal::ai_daemon::{AiDaemon, AiDaemonState};
use new_os_hal::apps::SystemApp;
use new_os_hal::audio::{AudioPath, AudioSession};
use new_os_hal::buddy::BuddyArena;
use new_os_hal::camera::permit_virtual_camera;
use new_os_hal::compositor::{DamageRect, DamageTracker};
use new_os_hal::image_hdr::{Arm64ImageHeader, IMAGE_HEADER_LEN};
use new_os_hal::net::{DnsCache, EthHeader, ETHERTYPE_SOFTBUS};
use new_os_hal::legacy;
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
use new_os_hal::SerialPort;

use crate::console::Console;
use crate::arch::{blk, gpu, input};
use crate::serial::{kprintln, Serial};

/// `boot`: what the loader passed on. The CPU must be ready for locks and output.
pub fn kernel_main(boot: usize) -> ! {
    let mut serial = Serial;
    let version = option_env!("VAYRA_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    kprintln!("VayraOS v{version} — Light. Connected. Local-First. ({})", arch::NAME);
    let machine = arch::start_machine(boot);
    let (free, total) = proc::memory();
    kprintln!("[boot] free={} KiB of {} KiB", free / 1024, total / 1024);

    // 1. Initialize tickless, energy-aware scheduler in Balanced mode.
    let mut sched = EnergyScheduler::new(PowerProfile::Balanced);
    let _ = sched.spawn(1, TaskClass::KernelService);
    let _ = sched.spawn(2, TaskClass::AiDaemon); // sleeps until invoked via IPC / Soft Bus
    let _ = sched.spawn(3, TaskClass::Foreground); // UI task
    let _ = sched.spawn(4, TaskClass::Background); // background sync task
    serial.write_str("[boot] energy-aware scheduler ready (tickless)\n");

    // 2. M3 power profile, wakeup budget & safe-point freezing verification.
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

    // 3. M2 capability-gated zero-copy IPC self-test: KernelService -> AiDaemon.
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

    // 4. M4 Distributed Soft Bus & AI Daemon live self-test.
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

    // 5. M5 Native declarative adaptive UI & cross-device app handoff self-test.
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

    // 6. Interrupts, and the devices that need them.
    arch::start_interrupts();
    let arch::Devices {
        files,
        files_part,
        system_parts,
        mut old_state,
        display,
        mut network,
        input_events: input_irqs,
        has_sound,
        drives,
        package,
    } = arch::start_devices(&machine);

    // Phase 1 Sprints 1–5 live kernel verification summary.
    let mut buddy = BuddyArena::new(0x10_0000, 16);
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
        src: [2; 6],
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

    // From here on this boot context is the "kernel" task, sharing the CPU with programs.
    proc::start();
    arch::start_cpus(&machine);
    kprintln!("[smp] {} CPU(s) running", proc::cpu_count());
    unsafe { arch::uart::enable_input() };
    let started = if cfg!(feature = "selftest") {
        proc::spawn_selftest(files, files_part)
    } else {
        let state = old_state.as_mut().and_then(read_old_state);
        proc::spawn_init(
            files,
            files_part,
            system_parts,
            display.as_ref(),
            state.as_ref().map(|s| &s[..]),
            network.as_ref().map(|n| n.mac),
            has_sound,
            machine.options,
            drives,
            package,
        )
    };
    if let Err(e) = started {
        kprintln!("[proc] could not start the first program: {:?}", e);
    }
    let mut console = Console::new();

    // What remains is the service task for devices that have no other owner.
    let wake_on = input_irqs | network.as_ref().map_or(0, |n| n.event) | SERVICE_EVENTS;
    let mut frames: Vec<u8> = Vec::new();
    let mut input_events: Vec<u8> = Vec::new();
    loop {
        let more = console.poll();
        let mut frames_wait = false;
        while let Some(n) = network.as_mut().filter(|_| !frames_wait) {
            // As many as fit in one message.
            while let Some(frame) = n.peek() {
                if frames.len() + 2 + frame.len() > MAX_MESSAGE - 8 {
                    break;
                }
                frames.extend_from_slice(&(frame.len() as u16).to_le_bytes());
                frames.extend_from_slice(frame);
                n.take();
            }
            if frames.is_empty() {
                break;
            }
            frames_wait = !proc::send_frames(&frames);
            if !frames_wait {
                frames.clear();
            }
        }
        while let Some(ev) = unsafe { input::poll_any_event() } {
            if input_events.len() < MAX_INPUT_EVENTS * 8 {
                input_events.extend_from_slice(&ev.event_type.to_le_bytes());
                input_events.extend_from_slice(&ev.code.to_le_bytes());
                input_events.extend_from_slice(&ev.value.to_le_bytes());
            }
        }
        if !input_events.is_empty() && proc::send_input(&input_events) {
            input_events.clear();
        }
        if let Some(d) = &display {
            if proc::take_changed().is_some_and(|area| !gpu::flush(d, area)) {
                kprintln!("[display] update failed");
            }
        }
        if !more {
            // A receiver is busy: offer it again soon.
            let timeout = match (frames_wait, input_events.is_empty()) {
                (true, _) => 1_000_000,
                (_, false) => 5_000_000,
                _ => u64::MAX,
            };
            proc::wait_devices(wake_on, timeout.min(input::quiet_ns()));
        }
    }
}

const SERVICE_EVENTS: u64 = proc::EVENT_SERIAL | proc::EVENT_CONSOLE | proc::EVENT_FLUSH;
/// Events kept while the window server is busy; later ones are lost.
const MAX_INPUT_EVENTS: usize = 512;

fn read_old_state(disk: &mut blk::Disk) -> Option<[u8; legacy::SECTOR]> {
    let (mut a, mut b) = ([0; legacy::SECTOR], [0; legacy::SECTOR]);
    let read = disk.read_sector(0, &mut a) && disk.read_sector(1, &mut b);
    legacy::newest(&a, &b).filter(|_| read).copied()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    arch::mask_all();
    serial::enter_panic();
    proc::halt_other_cpus();
    kprintln!("\n[PANIC] {}", info);
    arch::gpu::report(format_args!("{info}"));
    arch::halt()
}
