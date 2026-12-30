//! PCs with a 64-bit Intel or AMD processor, started by our UEFI loader (`loader/`).

mod ahci;
mod apic;
pub mod blk;
mod cpu;
pub mod gpu;
pub mod input;
pub mod interrupts;
pub mod mmu;
pub mod net;
mod pci;
mod power;
pub mod random;
pub mod smp;
pub mod sound;
pub mod timer;
pub mod uart;
mod xhci;

use core::arch::asm;
use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use new_os_hal::acpi;
use new_os_hal::boot::{self, BootInfo};
use new_os_hal::{gpt, system};

use super::{Devices, Signal};
use crate::proc;
use crate::serial::kprintln;

pub const NAME: &str = "x86_64";

/// Smaller partitions are not used for files.
const MIN_FS_SECTORS: u64 = (4 << 20) / blk::SECTOR_SIZE as u64;
/// Below this, only the start of the other CPUs uses memory.
const FIRST_RAM: usize = 1 << 20;

pub struct Machine {
    info: &'static BootInfo,
    pub options: &'static str,
}

static ACPI: AtomicPtr<acpi::Machine> = AtomicPtr::new(core::ptr::null_mut());

fn tables() -> Option<&'static acpi::Machine> {
    unsafe { ACPI.load(Ordering::Acquire).as_ref() }
}

#[repr(C, align(16))]
struct BootStack([u8; 64 * 1024]);
static mut BOOT_STACK: BootStack = BootStack([0; 64 * 1024]);

core::arch::global_asm!(
    r#"
.section .text.start, "ax"
.global _start
_start:
    cli
    cld
    lea  rsp, [rip + {stack} + {size}]
    xor  ebp, ebp
    call {main}
    ud2
"#,
    stack = sym BOOT_STACK,
    size = const size_of::<BootStack>(),
    main = sym arch_main,
);

unsafe extern "sysv64" fn arch_main(info: *const BootInfo) -> ! {
    cpu::init(0);
    interrupts::init();
    uart::init();
    crate::kernel_main(info as usize)
}

/// Finds out what the machine has, and hands its memory to the allocator. Call it once.
pub fn start_machine(info: usize) -> Machine {
    let info: &'static BootInfo = unsafe { &*(info as *const BootInfo) };
    assert!(info.magic == boot::MAGIC, "the loader does not fit to this kernel");
    unsafe { mmu::init(info) };
    let usable = || {
        info.regions().iter().filter(|r| r.kind == boot::USABLE).filter_map(|r| {
            let (start, end) = ((r.start as usize).max(FIRST_RAM), (r.end as usize).min(mmu::RAM_LIMIT));
            (start < end).then_some((start, end))
        })
    };
    // Everything between is not memory, or not ours.
    let mut holes = [(0, 0); boot::MAX_REGIONS + 3];
    let (mut count, mut at, mut ram) = (0, FIRST_RAM, 0);
    let mut hole = |from: usize, to: usize| {
        if from < to {
            holes[count] = (from, to);
            count += 1;
        }
    };
    let kernel_start = info.kernel.0 as usize;
    // In order, like the regions.
    let mut ours = [info.kernel, info.package].map(|(start, end)| (start as usize, end as usize));
    ours.sort_unstable();
    for (start, end) in usable() {
        hole(at, start);
        for (from, to) in ours.into_iter().filter(|o| o.0 < o.1 && (start..end).contains(&o.0)) {
            hole(from, to);
        }
        ram += end - start;
        at = end;
    }
    unsafe { proc::init_memory(FIRST_RAM, at, &holes[..count], ram) };

    let read = |at: u64, len: usize| {
        let ok = mmu::map_firmware(at as usize, len);
        ok.then(|| unsafe { core::slice::from_raw_parts(at as *const u8, len) })
    };
    match acpi::parse(info.acpi, read) {
        Some(m) => ACPI.store(alloc::boxed::Box::into_raw(alloc::boxed::Box::new(m)), Ordering::Release),
        None => kprintln!("[boot] no ACPI tables; assuming one CPU"),
    }
    unsafe { apic::init() };
    let hz = unsafe { timer::init(tables()) };
    kprintln!("[boot] kernel at {:#x}, counter at {} MHz", kernel_start, hz / 1_000_000);
    kprintln!("[boot] random numbers from: {}", random::start(info));
    if let copy @ 1.. = info.copy {
        kprintln!("[boot] copy {copy} of the system");
    }
    Machine { info, options: info.options() }
}

/// Checks that the timer can wake the CPU.
pub fn start_interrupts() {
    timer::set_deadline(Some(timer::now_ns() + 20_000_000));
    enable_interrupts();
    wait_for_interrupt();
}

/// Turns the computer off or starts it anew. Returns if it stays on.
pub fn power(restart: bool) {
    let known = tables();
    unsafe {
        if restart {
            power::restart(known.and_then(|t| t.reset));
        }
        if let Some(how) = known.and_then(|t| t.power) {
            power::off(&how);
        }
    }
}

pub fn start_cpus(machine: &Machine) {
    if let Some(m) = tables().filter(|m| m.cpus.len() > 1) {
        smp::start_others(m, machine.info.low_page as usize);
    }
}

/// Lets an old interrupt of the PC (see `interrupts::FIRST_OLD`) reach this CPU.
///
/// # Safety
/// Its handler must be ready.
unsafe fn enable_old(irq: u8) {
    if let Some(m) = tables() {
        apic::enable_old(m, irq);
    }
}

/// Finds the devices and starts them.
pub fn start_devices(machine: &Machine) -> Devices {
    let mut found = Devices::default();
    found.display = gpu::init(&machine.info.screen);
    match &found.display {
        Some(d) => kprintln!("[screen] {}x{}", d.width, d.height),
        None => kprintln!("[screen] none that can be used"),
    }
    let mut drives = alloc::vec::Vec::new();
    // Started from a USB stick: nothing on the drives is used, but they can be chosen for
    // an installation.
    let is_live = machine.options.split_whitespace().any(|o| o == "live");
    for d in pci::scan() {
        kprintln!("[pci] {:04x}:{:04x} class {:06x}", d.vendor, d.id, d.class);
        if d.class == ahci::CLASS {
            drives.extend(unsafe { ahci::start(&d) });
        } else if d.class == xhci::CLASS {
            if unsafe { xhci::start(&d) } {
                found.input_events |= 1 << xhci::EVENT;
            }
        } else if sound::is_known(&d) && !found.has_sound {
            found.has_sound = unsafe { sound::start(&d) };
            kprintln!("[sound] ready={}", found.has_sound);
        } else if net::is_known(&d) && found.network.is_none() {
            found.network = unsafe { net::Receiver::start(&d) };
            match &found.network {
                Some(n) => kprintln!("[net] ready, address {:02x?}", n.mac),
                None => kprintln!("[net] the network card does not start"),
            }
        }
    }
    for port in drives {
        kprintln!("[ahci] {}: {} MiB", port.name, port.sectors / 2048);
        let name = port.name.clone();
        let mut disk = blk::Disk::drive(port);
        if is_live {
            found.drives.push((name, disk));
            continue;
        }
        // Only what VayraOS made for itself. Anything else on the drive is never touched.
        // After an installation also only what belongs to this one, not to another drive.
        let wanted = machine.options.split_whitespace().find_map(|o| o.strip_prefix("drive="));
        let is_own = |p: &gpt::Partition| wanted.is_none_or(|w| w == system::drive_option(&p.unique));
        let parts = disk.partitions().unwrap_or_default();
        let part = parts.iter().find(|p| p.kind == gpt::FILES && is_own(p));
        if let Some(p) = part.filter(|p| part_len(p).is_some_and(|n| n >= MIN_FS_SECTORS) && found.files.is_none()) {
            kprintln!("[ahci] files are in its part from {} to {}", p.first, p.last);
            found.files_part = Some((p.first, part_len(p).expect("checked")));
            if wanted.is_some() {
                found.system_parts = system_parts(&parts, p, machine.info.copy_first());
                if let Some([cur, oth]) = found.system_parts {
                    kprintln!(
                        "[ahci] system copies: current {}..={}, other {}..={}",
                        cur.0, cur.0 + cur.1 - 1, oth.0, oth.0 + oth.1 - 1
                    );
                }
            }
            found.files = Some(disk);
        }
    }
    if found.files.is_none() {
        let bytes = proc::memory().0 / 4;
        kprintln!("[disk] files are kept in memory until the computer is turned off ({} MiB)", bytes >> 20);
        found.files = Some(blk::Disk::memory(bytes));
    }
    let old = unsafe { input::start() };
    found.input_events |= old;
    let (start, end) = machine.info.package;
    found.package = (start < end).then_some((start as usize, end as usize));
    kprintln!("[input] keyboard={} mouse={}", old >> input::KEYBOARD_IRQ & 1, old >> input::MOUSE_IRQ & 1);
    found
}

fn part_len(p: &gpt::Partition) -> Option<u64> {
    p.last.checked_sub(p.first)?.checked_add(1)
}

fn disjoint(a: &gpt::Partition, b: &gpt::Partition) -> bool {
    a.last < b.first || b.last < a.first
}

/// Finds the two system partitions on the same drive as `files` and orders them `(running, other)`.
fn system_parts(parts: &[gpt::Partition], files: &gpt::Partition, running_first: u64) -> Option<[(u64, u64); 2]> {
    if running_first == 0 {
        return None;
    }
    let sys: alloc::vec::Vec<&gpt::Partition> = parts.iter().filter(|p| p.kind == gpt::SYSTEM).collect();
    let [a, b] = sys.as_slice() else { return None };
    let (a_len, b_len) = (part_len(a)?, part_len(b)?);
    let min_sys = (system::HEAD / blk::SECTOR_SIZE) as u64;
    if a_len < min_sys || b_len < min_sys || !disjoint(a, b) || !disjoint(a, files) || !disjoint(b, files) {
        return None;
    }
    if a.first == running_first {
        Some([(a.first, a_len), (b.first, b_len)])
    } else if b.first == running_first {
        Some([(b.first, b_len), (a.first, a_len)])
    } else {
        None
    }
}

/// Masks interrupts and returns what [`irq_restore`] needs.
pub fn irq_save() -> u64 {
    let flags: u64;
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    flags
}

/// # Safety
/// `before` must come from the matching [`irq_save`] on this CPU.
pub unsafe fn irq_restore(before: u64) {
    if before & 1 << 9 != 0 {
        enable_interrupts();
    }
}

pub fn enable_interrupts() {
    unsafe { asm!("sti") };
}

pub fn wait_for_interrupt() {
    unsafe { asm!("hlt") };
}

/// Masks everything on this CPU, before a panic is reported.
pub fn mask_all() {
    unsafe { asm!("cli") };
}

pub fn halt() -> ! {
    loop {
        unsafe { asm!("cli", "hlt") };
    }
}

/// `cpu`: a number from [`smp::hardware_id`].
pub fn signal(cpu: u64, what: Signal) {
    let vector = match what {
        Signal::Reschedule => interrupts::RESCHEDULE,
        Signal::Halt => interrupts::HALT,
    };
    apic::send(cpu as u32, vector);
}

/// CPUs that have been asked to drop what they remember about pages, and have not yet.
static FORGET: AtomicU32 = AtomicU32::new(0);

/// Asks the CPUs in `cpus` (a bit for each) to do so, and waits until they have. Only with
/// the kernel lock, so there is one such question at a time.
fn ask_to_forget(cpus: u32) {
    if cpus == 0 {
        return;
    }
    FORGET.fetch_or(cpus, Ordering::SeqCst);
    for cpu in (0..smp::MAX_CPUS).filter(|c| cpus & 1 << c != 0) {
        apic::send(proc::hardware_id(cpu) as u32, interrupts::FORGET);
    }
    while FORGET.load(Ordering::Acquire) & cpus != 0 {
        core::hint::spin_loop();
    }
}

fn answer_forget() {
    let me = 1 << cpu::id();
    if FORGET.load(Ordering::Acquire) & me != 0 {
        mmu::forget_here();
        FORGET.fetch_and(!me, Ordering::AcqRel);
    }
}

/// Now and then during long work with interrupts masked: another CPU may be waiting for an
/// answer from this one.
#[inline(always)]
pub fn while_working() {
    if FORGET.load(Ordering::Relaxed) != 0 {
        answer_forget();
    }
}

/// Inside every loop that waits for another CPU with interrupts masked.
#[inline(always)]
pub fn while_waiting() {
    while_working();
    core::hint::spin_loop();
}

/// A system call from the kernel's own tasks.
pub fn kernel_call(number: u64, a0: u64, a1: u64) {
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => _,
            in("rdi") a0,
            inlateout("rsi") a1 => _,
            lateout("rdx") _,
        );
    }
}
