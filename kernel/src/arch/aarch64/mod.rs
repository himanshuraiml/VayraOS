//! 64-bit ARM: QEMU's `virt` machine with GICv3, PSCI and VirtIO devices.

pub mod blk;
mod gic;
pub mod gpu;
pub mod input;
pub mod interrupts;
pub mod mmu;
pub mod net;
pub mod random;
pub mod smp;
pub mod sound;
pub mod timer;
pub mod uart;
mod virtio;
mod virtqueue;

use core::sync::atomic::{AtomicU8, Ordering};

use new_os_abi::syscall::layout;
use new_os_hal::dtb::{
    dtb_total_size, parse_cpus, parse_memory, MemoryRegion, parse_options, psci_uses_smc, DtbError,
};
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::legacy;
use new_os_hal::TicklessTimer;

use super::{Devices, Signal};
use crate::proc;
use crate::serial::kprintln;

pub const NAME: &str = "aarch64";

core::arch::global_asm!(include_str!("boot.S"));

/// What the device tree tells us about the machine.
pub struct Machine {
    /// Separate blocks, in order.
    ram: [MemoryRegion; mmu::MAX_BLOCKS],
    ram_count: usize,
    dtb: (usize, usize),
    cpus: [u64; smp::MAX_CPUS],
    cpu_count: usize,
    psci_smc: Option<bool>,
    /// Stays in place: that memory is never given to anyone.
    pub options: &'static str,
}

const NO_RAM: MemoryRegion = MemoryRegion { base: 0, size: 0 };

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
    let dtb: &'static [u8] = unsafe { core::slice::from_raw_parts(addr as *const u8, size) };
    let mut ram = [NO_RAM; mmu::MAX_BLOCKS];
    let ram_count = parse_memory(dtb, &mut ram)?;
    for block in &ram[..ram_count] {
        kprintln!("[boot] DTB memory: base={:#x} size={:#x}", block.base, block.size);
    }
    let mut cpus = [0; smp::MAX_CPUS];
    Ok(Machine {
        ram,
        ram_count,
        dtb: (addr, addr + size),
        cpu_count: parse_cpus(dtb, &mut cpus)?,
        cpus,
        psci_smc: psci_uses_smc(dtb)?,
        options: parse_options(dtb)?,
    })
}

/// Exception vectors and MMU. Runs before anything else and may use no locks and no
/// output, which need the MMU (see `boot.S`).
#[no_mangle]
unsafe extern "C" fn early_init() {
    smp::init_boot_cpu();
    interrupts::init_vectors();
    mmu::init_and_enable();
}

#[no_mangle]
extern "C" fn arch_main(dtb_ptr: usize) -> ! {
    unsafe { uart::init() };
    crate::kernel_main(dtb_ptr)
}

/// Finds out what the machine has, and hands its memory to the allocator. Call it once.
pub fn start_machine(dtb_ptr: usize) -> Machine {
    kprintln!("[boot] PL011 UART ready, EL1 exception vectors installed");
    kprintln!("[boot] MMU & caches enabled (SCTLR_EL1.M={}, kernel memory hidden from EL0)", mmu::is_enabled() as u8);
    kprintln!("[boot] incoming dtb_ptr={:#x}", dtb_ptr);
    let alloc_base = mmu::kernel_end().next_multiple_of(PAGE_SIZE);
    let machine = discover_machine(dtb_ptr).unwrap_or_else(|e| {
        kprintln!("[boot] DTB unusable ({:?}); assuming one CPU and 16 MiB of free RAM", e);
        let mut ram = [NO_RAM; mmu::MAX_BLOCKS];
        ram[0] = MemoryRegion { base: mmu::RAM_BASE as u64, size: (alloc_base + 16 * 1024 * 1024 - mmu::RAM_BASE) as u64 };
        Machine {
            ram,
            ram_count: 1,
            dtb: (0, 0),
            cpus: [0; smp::MAX_CPUS],
            cpu_count: 0,
            psci_smc: None,
            options: "",
        }
    });
    // What must stay out: the device tree, and everything between the blocks.
    let mut holes = [(0, 0); mmu::MAX_BLOCKS + 1];
    holes[0] = machine.dtb;
    let (mut count, mut end, mut size) = (1, 0, 0);
    for block in &machine.ram[..machine.ram_count] {
        // Below that are devices, and above that programs.
        let from = (block.base as usize).max(mmu::RAM_BASE).next_multiple_of(mmu::BLOCK);
        let to = ((block.base + block.size) as usize).min(mmu::RAM_LIMIT) & !(mmu::BLOCK - 1);
        if from >= to {
            continue;
        }
        mmu::map_ram(from.max(alloc_base & !(mmu::BLOCK - 1)), to);
        if end != 0 {
            holes[count] = (end, from);
            count += 1;
        }
        size += to - from;
        end = to;
    }
    // Usually the device tree comes first, but its place is up to the firmware.
    holes[..count].sort_unstable();
    unsafe { proc::init_memory(alloc_base, end, &holes[..count], size) };
    machine
}

/// Starts the interrupt controller, and checks that the timer can wake the CPU.
pub fn start_interrupts() {
    unsafe { gic::init() };
    let timer = timer::ArmGenericTimer::init();
    kprintln!("[boot] ARM Generic Timer freq={}Hz now_ns={}", timer.freq_hz(), timer.now_ns());
    timer::set_deadline(Some(timer.now_ns() + 50_000_000));
    kprintln!("[gic] GICv3 online; armed 50ms one-shot timer PPI 27, sleeping in WFI...");
    enable_interrupts();
    wait_for_interrupt();
    kprintln!("[gic] timer_irq_count={}", interrupts::timer_irq_count());
}

/// How the firmware is called: 0 not at all, 1 `hvc`, 2 `smc`.
static FIRMWARE: AtomicU8 = AtomicU8::new(0);

/// Turns the machine off or starts it anew. Returns if it cannot.
pub fn power(restart: bool) {
    match FIRMWARE.load(Ordering::Acquire) {
        0 => {}
        how => smp::power(restart, how == 2),
    }
}

pub fn start_cpus(machine: &Machine) {
    if let Some(use_smc) = machine.psci_smc {
        FIRMWARE.store(1 + use_smc as u8, Ordering::Release);
        smp::start_secondaries(&machine.cpus[..machine.cpu_count], use_smc);
    }
}

/// Finds the VirtIO devices and starts them.
pub fn start_devices(_: &Machine) -> Devices {
    let mut found = Devices::default();
    let count = unsafe {
        virtio::scan(|dev| {
            kprintln!("[virtio] found {} v{} @ {:#x}", dev.kind.name(), dev.version, dev.base);
            virtio::enable_irq(dev.base);
            if dev.version != 2 {
                return;
            }
            match dev.kind {
                virtio::VirtioDeviceKind::Blk => {
                    let Some(mut disk) = blk::Disk::init(dev.base) else { return };
                    let for_files = holds_files(&mut disk);
                    let role = if for_files { "files" } else { "old desktop state (only read)" };
                    kprintln!("[virtio-blk] {} KiB disk for {}", disk.sectors / 2, role);
                    let slot = if for_files { &mut found.files } else { &mut found.old_state };
                    if slot.is_none() {
                        *slot = Some(disk);
                    } else {
                        kprintln!("[virtio-blk] ignored: only one disk for {}", role);
                    }
                }
                virtio::VirtioDeviceKind::Net if found.network.is_none() => {
                    found.network = net::Receiver::start(dev.base);
                    if let Some(n) = &found.network {
                        kprintln!("[virtio-net] ready, address {:02x?}", n.mac);
                    }
                }
                virtio::VirtioDeviceKind::Sound if !found.has_sound => {
                    found.has_sound = sound::start(dev.base);
                    kprintln!("[virtio-sound] ready={}", found.has_sound);
                }
                virtio::VirtioDeviceKind::Rng => {
                    kprintln!("[virtio-rng] ready={}", random::start(dev.base));
                }
                virtio::VirtioDeviceKind::Gpu => {
                    found.display = gpu::init(dev.base);
                    if let Some(d) = &found.display {
                        kprintln!("[virtio-gpu] display {}x{}", d.width, d.height);
                    }
                }
                virtio::VirtioDeviceKind::Input => {
                    if let Some(slot) = input::init_input_v2(dev.base) {
                        found.input_events |= virtio::irq_bit(dev.base);
                        kprintln!("[virtio-input] device ready slot={}", slot);
                    }
                }
                _ => {}
            }
        })
    };
    kprintln!("[virtio] total attached devices={}", count);
    found
}

/// Decides what a disk is for. One that holds saved desktop state always stays that.
fn holds_files(disk: &mut blk::Disk) -> bool {
    let mut first = [0; blk::SECTOR_SIZE];
    let readable = disk.read_sector(0, &mut first);
    let has_state = legacy::is_state(&first);
    readable && !has_state && disk.sectors >= blk::MIN_FS_SECTORS
}

/// Masks interrupts and returns the previous mask for [`irq_restore`].
pub fn irq_save() -> u64 {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", "msr daifset, #2", out(reg) daif, options(nostack));
    }
    daif
}

/// # Safety
/// `before` must come from the matching [`irq_save`] on this CPU.
pub unsafe fn irq_restore(before: u64) {
    core::arch::asm!("msr daif, {}", in(reg) before, options(nostack));
}

pub fn enable_interrupts() {
    unsafe { core::arch::asm!("msr daifclr, #2", options(nostack)) };
}

pub fn wait_for_interrupt() {
    unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
}

/// During long work with interrupts masked. Here CPUs need no answers from each other.
#[inline(always)]
pub fn while_working() {}

/// Inside every loop that waits for another CPU with interrupts masked.
#[inline(always)]
pub fn while_waiting() {
    core::hint::spin_loop();
}

/// Masks everything on this CPU, before a panic is reported.
pub fn mask_all() {
    unsafe { core::arch::asm!("msr daifset, #0xf", options(nomem, nostack)) };
}

pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("wfe", options(nomem, nostack)) };
    }
}

/// `cpu`: a number from [`smp::hardware_id`].
pub fn signal(cpu: u64, what: Signal) {
    let sgi = match what {
        Signal::Reschedule => gic::SGI_RESCHEDULE,
        Signal::Halt => gic::SGI_HALT,
    };
    gic::send_sgi(sgi, cpu);
}

/// A system call from the kernel's own tasks.
pub fn kernel_call(number: u64, a0: u64, a1: u64) {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") a0 => _,
            in("x1") a1,
        );
    }
}

const _: () = assert!(layout::STACK_TOP % 16 == 0);
