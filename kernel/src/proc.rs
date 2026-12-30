//! Processes: program loading, preemptive switching on every CPU, and fault isolation.
//!
//! The desktop runs as a kernel task alongside user processes. `EnergyScheduler`
//! decides who runs; a switch simply resumes a different saved [`TrapFrame`].
//! All of this state is guarded by one lock, held only for short, bounded work: what takes
//! long is done without it (see [`Kernel::unlocked`]).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use new_os_abi::caps::CapabilityTable;
use new_os_abi::syscall::{
    layout, notice, startup, SysError, SyscallNumber, MAX_THREADS, STATUS_FAULT, STATUS_KILLED,
};
use new_os_abi::{CapabilityHandle, PowerProfile, Rights};
use new_os_hal::elf::Elf;
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::objects::{Cap, Device, IpcError, Message, ObjectStore};
use new_os_hal::scheduler::{EnergyScheduler, TaskClass, TaskState};

use crate::arch::blk::Disk;
use crate::arch::gpu::Display;
use crate::arch::interrupts::TrapFrame;
use crate::arch::mmu::{self, Access, AddressSpace};
use crate::arch::smp::{self, cpu_id, MAX_CPUS};
use crate::arch::{irq_restore, irq_save, kernel_call, timer, Signal};
use crate::arch;
use crate::kalloc::{self, EmptyPages, FRAMES};
use crate::lock::TicketLock;
use crate::serial::kprintln;

include!(concat!(env!("OUT_DIR"), "/apps.rs"));

/// Whole pages, because programs map them.
#[repr(C, align(4096))]
struct Pages<T: ?Sized>(T);
/// Made by `build.rs`; see `new_os_abi::syscall::fonts`.
static FONTS: &Pages<[u8]> = &Pages(*include_bytes!(concat!(env!("OUT_DIR"), "/fonts.bin")));

/// Programs and their threads.
pub const MAX_PROCS: usize = 64;
pub const MAX_CAPS: usize = 64;
/// Starting a program leaves these to the kernel itself.
const LAST_FRAMES: usize = 64;
const KSTACK_SIZE: usize = 16 * 1024;
const TIME_SLICE_NS: u64 = 10_000_000;
/// The boot context, which becomes the desktop.
const SERVICE_SLOT: usize = 0;
const SERVICE_PID: u32 = 1;
/// Kernel-only call used by [`wait_devices`]; rejected when it comes from a program.
const WAIT_DEVICES: u64 = 0x1000;
/// Events for [`wait_devices`] besides device interrupts (see `arch::Devices`).
pub const EVENT_SERIAL: u64 = 1 << 32;
pub const EVENT_CONSOLE: u64 = 1 << 33;
pub const EVENT_FLUSH: u64 = 1 << 34;

#[repr(C, align(16))]
struct KernelStacks(UnsafeCell<[[u8; KSTACK_SIZE]; MAX_PROCS]>);
// Each stack is only used by the task in the matching slot.
unsafe impl Sync for KernelStacks {}
static KSTACKS: KernelStacks = KernelStacks(UnsafeCell::new([[0; KSTACK_SIZE]; MAX_PROCS]));

/// A program, or one more thread of it.
pub(crate) struct Proc {
    pub pid: u32,
    /// For a thread: the slot of its program, which has what all threads share: memory,
    /// capabilities and children.
    pub leader: Option<usize>,
    /// The program is ending with this status, as soon as no thread runs any more. It cannot
    /// start programs or threads.
    ending: Option<u64>,
    /// The address this thread waits for (see `FutexWait`).
    pub futex: Option<u64>,
    /// 0 when nobody will collect the exit status.
    pub parent: u32,
    /// Its own parent ended first. `parent` can end it but does not wait for it.
    adopted: bool,
    pub name: &'static str,
    /// `None` for kernel tasks, threads and for exited processes awaiting `Wait`.
    pub space: Option<AddressSpace>,
    pub frame: *mut TrapFrame,
    pub waiting_for: Option<u32>,
    pub exit_status: Option<u64>,
    pub heap_next: u64,
    pub caps: CapabilityTable<MAX_CAPS>,
    /// Shared memory in `space`; each entry holds a reference to its object.
    pub mapped: Vec<Mapping>,
    /// Objects this task is blocked on.
    pub blocked_on: [Option<u32>; 2],
    /// Where the ends of this program's children are announced; holds a reference.
    pub watcher: Option<Cap>,
    /// Memory for announcing this program's own end, so that cannot fail.
    last_words: Vec<u8>,
    /// When the blocked call gives up. Survives retries of the same call.
    pub deadline: Option<u64>,
    /// Killed while running on another CPU; ends at its next trap.
    killed: bool,
    /// Events this kernel task is sleeping for.
    wait_mask: u64,
}

pub(crate) struct Mapping {
    pub object: u32,
    pub start: u64,
    pub pages: usize,
}

/// `(left, top, right, bottom)`
type Area = (u32, u32, u32, u32);

#[derive(Clone, Copy)]
struct Cpu {
    online: bool,
    /// Slot of the running task, `None` while idle.
    current: Option<usize>,
    idle_frame: *mut TrapFrame,
    /// A reschedule signal is on its way.
    kicked: bool,
    deadline: Option<u64>,
}

pub(crate) struct Kernel {
    pub sched: EnergyScheduler,
    pub procs: [Option<Proc>; MAX_PROCS],
    pub objects: ObjectStore,
    cpus: [Cpu; MAX_CPUS],
    next_pid: u32,
    running: bool,
    /// Events nobody has collected yet.
    device_events: u64,
    /// The disks that programs can use.
    pub disks: Vec<SharedDisk>,
    /// Bounded windows onto `disks`, one per disk capability.
    pub windows: Vec<DiskWindow>,
    /// Where programs send text. The desktop task receives it.
    console: Option<Cap>,
    pub screen_size: (u32, u32),
    /// Changed part of the framebuffer that the desktop task has not shown yet.
    changed: Option<Area>,
    /// Who gets keyboard and mouse input.
    input: Option<Cap>,
    /// Where received network frames go.
    frames: Option<Cap>,
    /// Address of the network card.
    pub mac: u64,
}

pub const NOBODY: u32 = 0;

/// Guards `KERNEL`. Released from assembly at the end of a trap (see [`Resume`]).
static KERNEL_LOCK: TicketLock = TicketLock::new();
struct KernelCell(UnsafeCell<Kernel>);
unsafe impl Sync for KernelCell {}
static KERNEL: KernelCell = KernelCell(UnsafeCell::new(Kernel {
    sched: EnergyScheduler::new(PowerProfile::Balanced),
    procs: [const { None }; MAX_PROCS],
    objects: ObjectStore::new(),
    cpus: [Cpu {
        online: false,
        current: None,
        idle_frame: core::ptr::null_mut(),
        kicked: false,
        deadline: None,
    }; MAX_CPUS],
    next_pid: SERVICE_PID + 1,
    running: false,
    device_events: 0,
    disks: Vec::new(),
    windows: Vec::new(),
    console: None,
    screen_size: (0, 0),
    changed: None,
    input: None,
    frames: None,
    mac: 0,
}));

static RAM_BYTES: AtomicUsize = AtomicUsize::new(0);
/// Hardware numbers of online CPUs, readable without the lock (for panics).
static HARDWARE_ID: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];

/// How a trap ends. The assembly takes the two values from registers.
#[repr(C)]
pub struct Resume {
    pub frame: *mut TrapFrame,
    /// To release once the old stack is not used any more; null if none was taken.
    lock: *const TicketLock,
}

impl Resume {
    fn locked(frame: *mut TrapFrame) -> Self {
        Self { frame, lock: &KERNEL_LOCK }
    }
}

/// Takes the kernel lock for the rest of this trap.
fn lock_for_trap() -> &'static mut Kernel {
    KERNEL_LOCK.acquire();
    unsafe { &mut *KERNEL.0.get() }
}

/// Runs `f` with the kernel locked. Must not be nested.
fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> R {
    let before = irq_save();
    KERNEL_LOCK.acquire();
    let k = unsafe { &mut *KERNEL.0.get() };
    let result = f(k);
    k.dispatch();
    unsafe {
        KERNEL_LOCK.release();
        irq_restore(before);
    }
    result
}

/// Hands `[start, end)` to the frame allocator, keeping `reserved` out of it. `ram`: how
/// much memory the machine has.
///
/// # Safety
/// See [`kalloc::init`].
pub unsafe fn init_memory(start: usize, end: usize, reserved: &[(usize, usize)], ram: usize) {
    RAM_BYTES.store(ram, Ordering::Relaxed);
    kalloc::init(start, end, reserved);
}

/// `(free, total)` bytes of RAM; the difference includes the kernel itself.
pub fn memory() -> (usize, usize) {
    (
        FRAMES.lock().free_frames() * PAGE_SIZE,
        RAM_BYTES.load(Ordering::Relaxed),
    )
}

/// Turns the calling boot context into the desktop task and starts multitasking.
pub fn start() {
    with_kernel(|k| {
        let stack = smp::idle_stack_top(0);
        let idle = frame_below(stack);
        unsafe { idle.write(TrapFrame::kernel(idle_loop, stack)) };
        k.procs[SERVICE_SLOT] = Some(Proc::new(SERVICE_PID, 0, "kernel"));
        k.sched.spawn(SERVICE_PID, TaskClass::Foreground);
        k.sched.set_state(SERVICE_PID, TaskState::Running);
        k.cpus[0].idle_frame = idle;
        k.cpus[0].current = Some(SERVICE_SLOT);
        k.set_online(0);
        k.running = true;
    });
}

/// Secondary CPUs end up here: announce this CPU, then run tasks as they appear.
pub fn run_idle_cpu() -> ! {
    with_kernel(|k| k.set_online(cpu_id()));
    arch::enable_interrupts();
    // The first trap records this context as the CPU's idle task.
    kernel_call(SyscallNumber::Yield as u64, 0, 0);
    idle_loop()
}

extern "C" fn idle_loop() -> ! {
    loop {
        arch::wait_for_interrupt();
    }
}

/// The number that the hardware knows this CPU by.
#[cfg(target_arch = "x86_64")]
pub fn hardware_id(cpu: usize) -> u64 {
    HARDWARE_ID[cpu].load(Ordering::Acquire)
}

pub fn is_online(cpu: usize) -> bool {
    HARDWARE_ID[cpu].load(Ordering::Acquire) != u64::MAX
}

pub fn cpu_count() -> usize {
    (0..MAX_CPUS).filter(|c| is_online(*c)).count()
}

/// Stops every other CPU. Used by the panic handler, so it takes no locks.
pub fn halt_other_cpus() {
    let me = smp::hardware_id();
    for a in &HARDWARE_ID {
        let a = a.load(Ordering::Acquire);
        if a != u64::MAX && a != me {
            arch::signal(a, Signal::Halt);
        }
    }
}

/// Starts the self-test, which gets the raw disk (or its files partition) if there is one.
pub fn spawn_selftest(disk: Option<Disk>, files_part: Option<(u64, u64)>) -> Result<u32, SysError> {
    with_kernel(|k| {
        let cap = k.attach_disk_part(disk, files_part)?.map(|(_, cap)| cap);
        k.spawn(Loaded::new("selftest")?, 0, 0, [cap, None])
    })
}

/// Starts `init` with access to the console and to the devices there are.
/// `old_state` is a sector of a desktop state disk, for import.
pub fn spawn_init(
    disk: Option<Disk>,
    files_part: Option<(u64, u64)>,
    system_parts: Option<[(u64, u64); 2]>,
    display: Option<&Display>,
    old_state: Option<&[u8]>,
    mac: Option<[u8; 6]>,
    has_sound: bool,
    options: &str,
    drives: Vec<(String, Disk)>,
    package: Option<(usize, usize)>,
) -> Result<u32, SysError> {
    with_kernel(|k| {
        let console = k.objects.create_endpoint().ok_or(SysError::NoMemory)?;
        k.console = Some(console);
        let start = k.objects.create_endpoint().ok_or(SysError::NoMemory)?;
        let write_only = Cap {
            rights: Rights::WRITE,
            ..console
        };
        k.objects.retain(write_only);
        let (disk_idx, disk) = match k.attach_disk_part(disk, files_part)? {
            Some((idx, cap)) => (Some(idx), Some(cap)),
            None => (None, None),
        };
        let (system_current, system_other) = match (disk_idx, system_parts) {
            (Some(idx), Some([cur, oth])) => (
                Some(k.attach_disk_window(idx, cur.0, cur.1)?),
                Some(k.attach_disk_window(idx, oth.0, oth.1)?),
            ),
            _ => (None, None),
        };
        let (screen, framebuffer) = match display {
            Some(display) => k.attach_display(display)?,
            None => (None, None),
        };
        let network = k.attach_network(mac)?;
        let sound = match has_sound {
            true => Some(k.objects.create_device(Device::Sound).ok_or(SysError::NoMemory)?),
            false => None,
        };
        let fonts = k.attach_fonts()?;
        let power = k.objects.create_device(Device::Power).ok_or(SysError::NoMemory)?;
        for (tag, cap, data) in [
            (startup::CONSOLE, Some(write_only), &[][..]),
            (startup::DISK, disk, &[]),
            (startup::SYSTEM_CURRENT, system_current, &[]),
            (startup::SYSTEM_OTHER, system_other, &[]),
            (startup::SCREEN, screen, &[]),
            (startup::FRAMEBUFFER, framebuffer, &[]),
            (startup::OLD_STATE, None, old_state.unwrap_or(&[])),
            (startup::NETWORK_DEVICE, network, &[]),
            (startup::SOUND_DEVICE, sound, &[]),
            (startup::FONTS, Some(fonts), &[]),
            (startup::POWER, Some(power), &[]),
            (startup::OPTIONS, None, options.as_bytes()),
        ] {
            if cap.is_none() && data.is_empty() {
                continue;
            }
            let message = Message {
                sender: SERVICE_PID,
                label: 0,
                data: [&[tag], data].concat(),
                cap,
            };
            k.objects.send(start.object, message);
        }
        let read_only = Cap {
            rights: Rights::READ,
            ..start
        };
        for (name, drive) in drives {
            let cap = k.attach_disk_part(Some(drive), None)?.map(|(_, cap)| cap);
            let data = [&[startup::DRIVE], name.as_bytes()].concat();
            k.objects.send(start.object, Message { sender: SERVICE_PID, label: 0, data, cap });
        }
        if let Some((from, to)) = package {
            let pages = (from..to).step_by(PAGE_SIZE).collect();
            let cap = k.objects.create_shared(pages).map_err(|_| SysError::NoMemory)?;
            // Never freed: it is not in the list of free memory.
            k.objects.retain(cap);
            let cap = Some(Cap { rights: Rights::READ, ..cap });
            k.objects.send(start.object, Message { sender: SERVICE_PID, label: 0, data: Vec::from([startup::PACKAGE]), cap });
        }
        let pid = k.spawn(Loaded::new("init")?, startup::ARG, 0, [Some(read_only), None]);
        k.release(start);
        pid
    })
}

/// The next message to the console. The caller takes over the attached capability.
pub fn console_receive() -> Option<Message> {
    with_kernel(|k| {
        let id = k.console?.object;
        let message = k.objects.receive(id)?;
        k.wake_blocked(Some(id));
        Some(message)
    })
}

/// Sends `data` to `to` and drops that capability. `false` if nobody can receive it.
pub fn reply(to: Cap, data: Vec<u8>) -> bool {
    with_kernel(|k| {
        let (object, label) = k.objects.destination(to.object);
        let ok = to.rights.contains(Rights::WRITE) && k.objects.can_send(object).is_ok();
        if ok {
            let message = Message {
                sender: SERVICE_PID,
                label,
                data,
                cap: None,
            };
            k.objects.send(object, message);
            k.wake_blocked(Some(object));
        }
        k.release(to);
        ok
    })
}

pub fn drop_cap(cap: Cap) {
    with_kernel(|k| k.release(cap));
}

/// Ends `pid` and all that it has started, provided `ancestor` started it, directly or not.
pub fn kill_all(ancestor: u32, pid: u32) -> Result<(), SysError> {
    with_kernel(|k| k.kill(ancestor, pid, true))
}

/// The part of the framebuffer changed since the last call, as `(x, y, width, height)`.
pub fn take_changed() -> Option<Area> {
    with_kernel(|k| k.changed.take()).map(|(l, t, r, b)| (l, t, r - l, b - t))
}

/// Passes on `events` (see `notice::INPUT`). `false` if they must be sent again later.
pub fn send_input(events: &[u8]) -> bool {
    with_kernel(|k| k.send_notice(k.input, notice::INPUT, events))
}

/// Passes on network frames (see `notice::FRAMES`). `false` as for [`send_input`].
pub fn send_frames(frames: &[u8]) -> bool {
    with_kernel(|k| k.send_notice(k.frames, notice::FRAMES, frames))
}

/// Sleeps until a device in `mask` (see `arch::Devices`) has interrupted since the
/// last call, or `timeout_ns` passes. May return early; callers re-check their device.
pub fn wait_devices(mask: u64, timeout_ns: u64) {
    if HARDWARE_ID[0].load(Ordering::Acquire) == u64::MAX {
        core::hint::spin_loop(); // Still booting: no scheduler yet.
        return;
    }
    kernel_call(WAIT_DEVICES, mask, timeout_ns);
}

fn frame_below(stack_top: usize) -> *mut TrapFrame {
    (stack_top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame
}

/// Timer, device or reschedule interrupt: wakes tasks and resumes the next one.
pub fn on_interrupt(frame: *mut TrapFrame, device: Option<u64>) -> Resume {
    let k = lock_for_trap();
    k.device_events |= device.unwrap_or(0);
    if !k.running {
        return Resume::locked(frame);
    }
    if device.is_some() {
        k.deliver_device_events();
        k.settle_disk();
    }
    k.end_if_killed();
    Resume::locked(k.switch(frame))
}

/// Kills the current user process after a CPU fault and carries on.
pub fn fault(frame: *mut TrapFrame, class: u64, far: u64) -> Resume {
    let k = lock_for_trap();
    let p = k.current_proc();
    kprintln!(
        "[proc] killed {} (pid {}): fault class={:#x} pc={:#x} addr={:#x}",
        p.name,
        p.pid,
        class,
        unsafe { (*frame).pc() },
        far
    );
    k.terminate_current(STATUS_FAULT | class);
    Resume::locked(k.switch(frame))
}

pub fn syscall(frame: *mut TrapFrame) -> Resume {
    let f = unsafe { &mut *frame };
    if let Some(values) = crate::syscall::without_lock(f.number()) {
        f.set_results(values);
        return Resume { frame, lock: core::ptr::null() };
    }
    Resume::locked(locked_syscall(frame, f))
}

fn locked_syscall(frame: *mut TrapFrame, f: &mut TrapFrame) -> *mut TrapFrame {
    let k = lock_for_trap();
    if k.cpus[cpu_id()].current.is_none() {
        return k.switch(frame); // An idle CPU asking for work.
    }
    if k.end_if_killed() {
        return k.switch(frame);
    }
    if f.number() == WAIT_DEVICES && k.current_proc().space.is_none() {
        return k.wait_for_devices(f);
    }
    k.handle_syscall(f)
}

impl Proc {
    fn new(pid: u32, parent: u32, name: &'static str) -> Self {
        Self {
            pid,
            leader: None,
            ending: None,
            futex: None,
            parent,
            name,
            space: None,
            frame: core::ptr::null_mut(),
            waiting_for: None,
            exit_status: None,
            heap_next: layout::HEAP_BASE,
            caps: CapabilityTable::new(),
            mapped: Vec::new(),
            blocked_on: [None; 2],
            adopted: false,
            watcher: None,
            last_words: Vec::new(),
            deadline: None,
            killed: false,
            wait_mask: 0,
        }
    }
}

/// A program in memory that nobody runs yet.
pub struct Loaded {
    name: &'static str,
    entry: u64,
    space: AddressSpace,
}

impl Loaded {
    /// Takes long, and needs no kernel lock.
    pub fn new(name: &str) -> Result<Self, SysError> {
        let &(name, image) = APPS.iter().find(|(n, _)| *n == name).ok_or(SysError::NotFound)?;
        let elf = Elf::parse(image, layout::IMAGE_BASE, layout::HEAP_BASE).map_err(|_| SysError::Invalid)?;
        // For each part its pages and the tables for them, and four tables above those.
        let with_tables = |bytes: u64| (bytes as usize).div_ceil(PAGE_SIZE) * 513 / 512 + 3;
        let mut count = with_tables(stack_size(&elf)) + 4;
        for part in elf.segments() {
            count += with_tables(part.map_err(|_| SysError::Invalid)?.mem_size);
        }
        let mut pages = EmptyPages::take(count, LAST_FRAMES).ok_or(SysError::NoMemory)?;
        let mut space = AddressSpace::new(&mut pages).ok_or(SysError::NoMemory)?;
        if !load(&mut space, &mut pages, &elf) {
            space.destroy();
            return Err(SysError::NoMemory);
        }
        Ok(Self { name, entry: elf.entry, space })
    }

    /// For one that is not started after all.
    pub fn forget(self) {
        self.space.destroy();
    }
}

impl Kernel {
    /// Does work that takes long and needs nothing of the kernel, while other CPUs may use it.
    /// After that anything may have changed, except that the current task still runs here:
    /// others can only mark it as `killed`, so its memory and its stack stay.
    ///
    /// Not after the current task has been taken from this CPU or has ended: then its stack,
    /// which is in use here, could go to somebody else.
    pub fn unlocked<R>(&mut self, work: impl FnOnce() -> R) -> R {
        // Others write to what `self` points to meanwhile. The compiler does not know that, so
        // it is told that this assembly does.
        let changed = |k: *mut Self| unsafe { core::arch::asm!("/* {} */", in(reg) k, options(nostack, preserves_flags)) };
        changed(self);
        unsafe { KERNEL_LOCK.release() };
        let result = work();
        KERNEL_LOCK.acquire();
        changed(self);
        result
    }

    /// The program that is running.
    pub fn current_proc(&mut self) -> &mut Proc {
        let slot = self.leader_of(self.current_slot());
        self.procs[slot].as_mut().expect("current program")
    }

    /// The thread that is running.
    pub fn current_task(&mut self) -> &mut Proc {
        let slot = self.current_slot();
        self.procs[slot].as_mut().expect("current task")
    }

    fn leader_of(&self, slot: usize) -> usize {
        self.procs[slot].as_ref().and_then(|p| p.leader).unwrap_or(slot)
    }

    /// Whether the task in `slot` is the program in `leader` or one of its threads.
    pub fn belongs_to(&self, slot: usize, leader: usize) -> bool {
        self.procs[slot].is_some() && self.leader_of(slot) == leader
    }

    fn current_slot(&self) -> usize {
        self.cpus[cpu_id()].current.expect("a running task")
    }

    pub fn slot_of(&self, pid: u32) -> Option<usize> {
        self.procs
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| p.pid == pid))
    }

    fn set_online(&mut self, cpu: usize) {
        self.cpus[cpu].online = true;
        HARDWARE_ID[cpu].store(smp::hardware_id(), Ordering::Release);
    }

    /// Saves the current task's frame and returns the frame of the next task.
    pub fn switch(&mut self, frame: *mut TrapFrame) -> *mut TrapFrame {
        let me = cpu_id();
        let mut previous_pid = 0;
        match self.cpus[me].current {
            None => self.cpus[me].idle_frame = frame,
            // The slot is empty if the task just exited.
            Some(slot) => {
                if let Some(p) = self.procs[slot].as_mut() {
                    p.frame = frame;
                    previous_pid = p.pid;
                    if self.sched.task_state(p.pid) == Some(TaskState::Running) {
                        self.sched.set_state(p.pid, TaskState::Ready);
                    }
                }
            }
        }
        let now = timer::now_ns();
        self.sched.wake_expired(now);
        let next = self.sched.pick_next_after(previous_pid);
        self.cpus[me].current = next.and_then(|pid| self.slot_of(pid));
        self.cpus[me].kicked = false;

        let (root, resume) = match self.cpus[me].current {
            None => (mmu::kernel_root(), self.cpus[me].idle_frame),
            Some(slot) => {
                let program = self.procs[self.leader_of(slot)].as_ref();
                let root = program.and_then(|p| p.space.as_ref()).map(|s| s.root());
                let p = self.procs[slot].as_mut().expect("scheduled task");
                p.wait_mask = 0;
                p.blocked_on = [None; 2]; // Its timeout may have expired.
                p.futex = None;
                self.sched.set_state(p.pid, TaskState::Running);
                (root.unwrap_or_else(mmu::kernel_root), p.frame)
            }
        };
        unsafe { mmu::activate(root) };

        // Tickless: wake only for the next sleeper, or to share the CPU (see `dispatch`).
        self.cpus[me].deadline = self.sched.next_timer_deadline_ns();
        timer::set_deadline(self.cpus[me].deadline);
        self.dispatch();
        resume
    }

    /// Finds CPU time for waiting tasks: signals idle CPUs, and if those are not
    /// enough, limits the current task to one time slice. Call after anything that
    /// may have made a task ready.
    pub fn dispatch(&mut self) {
        if !self.running {
            return;
        }
        let me = cpu_id();
        let mut waiting = self.sched.ready_count();
        for (i, cpu) in self.cpus.iter_mut().enumerate() {
            if waiting == 0 {
                return;
            }
            if i != me && cpu.online && cpu.current.is_none() {
                if !cpu.kicked {
                    cpu.kicked = true;
                    arch::signal(HARDWARE_ID[i].load(Ordering::Relaxed), Signal::Reschedule);
                }
                waiting -= 1;
            }
        }
        if waiting > 0 {
            let slice_end = timer::now_ns() + TIME_SLICE_NS;
            if self.cpus[me].deadline.map_or(true, |d| d > slice_end) {
                self.cpus[me].deadline = Some(slice_end);
                timer::set_deadline(Some(slice_end));
            }
        }
    }

    fn deliver_device_events(&mut self) {
        for p in self.procs.iter_mut().flatten() {
            if p.wait_mask & self.device_events != 0 {
                self.device_events &= !p.wait_mask;
                p.wait_mask = 0;
                self.sched.set_state(p.pid, TaskState::Ready);
            }
        }
    }

    fn wait_for_devices(&mut self, f: &mut TrapFrame) -> *mut TrapFrame {
        let [mask, timeout, ..] = f.args();
        if self.device_events & mask != 0 {
            self.device_events &= !mask;
            return f;
        }
        let p = self.current_task();
        p.wait_mask = mask;
        let pid = p.pid;
        let state = match timeout {
            u64::MAX => TaskState::Blocked,
            ns => TaskState::Sleeping {
                wake_at_ns: timer::now_ns().saturating_add(ns),
            },
        };
        self.sched.set_state(pid, state);
        self.switch(f)
    }

    /// Starts a program. `grants` are copied into it as its first capabilities.
    pub fn spawn(
        &mut self,
        Loaded { name, entry, mut space }: Loaded,
        arg: u64,
        parent: u32,
        grants: [Option<Cap>; 2],
    ) -> Result<u32, SysError> {
        let pid = self.next_pid;
        let mut p = Proc::new(pid, parent, name);
        let slot = self.procs.iter().position(Option::is_none);
        let slot = slot.filter(|_| p.last_words.try_reserve_exact(16).is_ok());
        let Some(slot) = slot.filter(|_| self.sched.spawn(pid, TaskClass::Foreground)) else {
            space.destroy();
            return Err(SysError::NoMemory);
        };
        space.asid = slot as u16 + 1;
        p.space = Some(space);
        self.next_pid += 1;

        let frame = frame_below(KSTACKS.0.get() as usize + (slot + 1) * KSTACK_SIZE);
        let mut args = [arg, 0, 0];
        for (i, cap) in grants.into_iter().enumerate() {
            let Some(cap) = cap else { continue };
            let handle = p.caps.insert(cap.object as u64, cap.rights);
            self.objects.retain(cap);
            args[1 + i] = handle.expect("empty table").0;
        }
        unsafe { frame.write(TrapFrame::program(entry, layout::STACK_TOP, args, 0)) };
        p.frame = frame;
        self.procs[slot] = Some(p);
        Ok(pid)
    }

    /// Starts one more thread of the current program.
    pub fn spawn_thread(&mut self, entry: u64, stack: u64, arg: u64, tls: u64) -> Result<u32, SysError> {
        let leader = self.leader_of(self.current_slot());
        if stack % 16 != 0 {
            return Err(SysError::Invalid);
        }
        if self.is_ending() {
            return Err(SysError::Denied);
        }
        let threads = (0..MAX_PROCS).filter(|s| self.belongs_to(*s, leader)).count();
        let slot = self.procs.iter().position(Option::is_none).filter(|_| threads < MAX_THREADS);
        let slot = slot.ok_or(SysError::NoMemory)?;
        let pid = self.next_pid;
        if !self.sched.spawn(pid, TaskClass::Foreground) {
            return Err(SysError::NoMemory);
        }
        self.next_pid += 1;
        let mut p = Proc::new(pid, NOBODY, self.current_proc().name);
        p.leader = Some(leader);
        p.frame = frame_below(KSTACKS.0.get() as usize + (slot + 1) * KSTACK_SIZE);
        // Addresses that are not the program's own only make it crash.
        unsafe { p.frame.write(TrapFrame::program(entry, stack, [arg, 0, 0], tls)) };
        self.procs[slot] = Some(p);
        Ok(pid)
    }

    /// Ends the current thread; the caller must then switch. Not for the first one.
    pub fn end_thread(&mut self, done: u64) -> Result<(), SysError> {
        let slot = self.current_slot();
        if self.leader_of(slot) == slot {
            return Err(SysError::Invalid);
        }
        if done != 0 {
            let space = self.current_proc().space.as_ref();
            if done % 4 != 0 || !space.is_some_and(|s| s.copy_out(done, &1u32.to_le_bytes())) {
                return Err(SysError::Fault);
            }
            self.wake_futex(done, u64::MAX);
        }
        self.remove_thread(slot);
        Ok(())
    }

    /// Forgets a thread that is not running on another CPU.
    fn remove_thread(&mut self, slot: usize) {
        if let Some(p) = self.procs[slot].take() {
            self.sched.remove(p.pid);
            self.abandon_disk(p.pid);
        }
    }

    /// Lets waiting threads of the current program look at `address` again.
    pub fn wake_futex(&mut self, address: u64, count: u64) -> u64 {
        let leader = self.leader_of(self.current_slot());
        let mut woken = 0;
        for slot in 0..MAX_PROCS {
            if woken == count {
                break;
            }
            if !self.belongs_to(slot, leader) {
                continue;
            }
            if let Some(p) = self.procs[slot].as_mut().filter(|p| p.futex == Some(address)) {
                p.futex = None;
                self.sched.set_state(p.pid, TaskState::Ready);
                woken += 1;
            }
        }
        woken
    }

    fn abandon_disk(&mut self, pid: u32) {
        let mut was_busy = false;
        for d in &mut self.disks {
            if d.owner == Some(pid) {
                d.owner = Some(NOBODY);
                was_busy = true;
            }
            if let Some(pos) = d.waiters.iter().position(|w| *w == pid) {
                d.waiters.remove(pos);
                if pos == 0 && d.owner.is_none() {
                    was_busy = true;
                }
            }
        }
        if was_busy {
            self.settle_disk();
        }
    }

    /// Looks up one of the current process's capabilities.
    pub fn cap(&mut self, handle: u64, needed: Rights) -> Result<Cap, SysError> {
        self.current_proc()
            .caps
            .get(CapabilityHandle(handle))
            .filter(|e| e.rights.contains(needed))
            .map(|e| Cap {
                object: e.object_id as u32,
                rights: e.rights,
            })
            .ok_or(SysError::Denied)
    }

    /// Drops a reference and wakes anyone who might notice.
    pub fn release(&mut self, cap: Cap) {
        self.objects.release(cap, &mut |page| {
            FRAMES.lock().free(page);
        });
        // Releasing one object can close others, so let every waiter look again.
        self.wake_blocked(None);
    }

    /// Wakes tasks blocked on `object` (or on any). They simply retry their call.
    pub fn wake_blocked(&mut self, object: Option<u32>) {
        for p in self.procs.iter_mut().flatten() {
            let waiting = p.blocked_on.iter().flatten().any(|o| object.map_or(true, |w| w == *o));
            if waiting {
                p.blocked_on = [None; 2];
                self.sched.set_state(p.pid, TaskState::Ready);
            }
        }
    }

    /// Makes `disk` available to programs over `part` (or the whole disk if `None`).
    /// The kernel keeps the returned capability and returns the disk index.
    fn attach_disk_part(
        &mut self,
        disk: Option<Disk>,
        part: Option<(u64, u64)>,
    ) -> Result<Option<(usize, Cap)>, SysError> {
        let Some(disk) = disk else { return Ok(None) };
        let (first, sectors) = part.unwrap_or((0, disk.sectors));
        let end = first.checked_add(sectors).ok_or(SysError::Invalid)?;
        if sectors == 0 || end > disk.sectors {
            return Err(SysError::Invalid);
        }
        let mut waiters = VecDeque::new();
        waiters.try_reserve_exact(MAX_PROCS).map_err(|_| SysError::NoMemory)?;
        let cap = self.objects.create_device(Device::Disk).ok_or(SysError::NoMemory)?;
        let index = self.disks.len();
        self.objects.retain(cap);
        self.disks.push(SharedDisk {
            disk,
            wait_id: cap.object,
            owner: None,
            owner_window: 0,
            waiters,
        });
        self.windows.push(DiskWindow { object: cap.object, disk: index, first, sectors });
        Ok(Some((index, cap)))
    }

    /// Creates another bounded capability onto an already attached disk.
    fn attach_disk_window(&mut self, disk: usize, first: u64, sectors: u64) -> Result<Cap, SysError> {
        let end = first.checked_add(sectors).ok_or(SysError::Invalid)?;
        if sectors == 0 || end > self.disks[disk].disk.sectors {
            return Err(SysError::Invalid);
        }
        let cap = self.objects.create_device(Device::Disk).ok_or(SysError::NoMemory)?;
        self.objects.retain(cap);
        self.windows.push(DiskWindow { object: cap.object, disk, first, sectors });
        Ok(cap)
    }

    /// The fonts, which are part of the kernel image, as memory that programs can only read.
    fn attach_fonts(&mut self) -> Result<Cap, SysError> {
        let start = FONTS.0.as_ptr() as usize;
        let pages = (start..start + FONTS.0.len()).step_by(PAGE_SIZE).collect();
        let fonts = self.objects.create_shared(pages).map_err(|_| SysError::NoMemory)?;
        // One reference is never given away, so these pages are never freed.
        self.objects.retain(fonts);
        Ok(Cap {
            rights: Rights::READ,
            ..fonts
        })
    }

    /// Creates the capabilities for the screen device and its framebuffer.
    fn attach_display(&mut self, d: &Display) -> Result<(Option<Cap>, Option<Cap>), SysError> {
        let screen = self.objects.create_device(Device::Screen).ok_or(SysError::NoMemory)?;
        let end = d.pixels + d.bytes();
        let pages = (d.pixels..end).step_by(PAGE_SIZE).collect();
        let pixels = self.objects.create_shared(pages).map_err(|_| SysError::NoMemory)?;
        // One reference is never given away: the device keeps using this memory.
        self.objects.retain(pixels);
        self.screen_size = (d.width, d.height);
        Ok((Some(screen), Some(pixels)))
    }

    pub fn note_changed(&mut self, area: Area) {
        self.changed = Some(match self.changed {
            None => area,
            Some(a) => (a.0.min(area.0), a.1.min(area.1), a.2.max(area.2), a.3.max(area.3)),
        });
        self.device_events |= EVENT_FLUSH;
        self.deliver_device_events();
    }

    pub fn listen_to_input(&mut self, to: Cap) {
        self.objects.retain(to);
        if let Some(old) = self.input.replace(to) {
            self.release(old);
        }
    }

    pub fn listen_to_network(&mut self, to: Cap) {
        self.objects.retain(to);
        if let Some(old) = self.frames.replace(to) {
            self.release(old);
        }
    }

    /// `false` if the receiver is busy.
    fn send_notice(&mut self, to: Option<Cap>, kind: u8, content: &[u8]) -> bool {
        let Some(to) = to else { return true };
        match self.objects.can_send(to.object) {
            Ok(()) => {
                let mut data = Vec::new();
                if data.try_reserve_exact(8 + content.len()).is_err() {
                    return false;
                }
                data.resize(8, 0);
                data[0] = kind;
                data.extend_from_slice(content);
                let message = Message {
                    sender: 0,
                    label: 0,
                    data,
                    cap: None,
                };
                self.objects.send(to.object, message);
                self.wake_blocked(Some(to.object));
                true
            }
            Err(IpcError::WouldBlock) => false,
            Err(_) => {
                for listener in [&mut self.input, &mut self.frames] {
                    if *listener == Some(to) {
                        *listener = None;
                    }
                }
                self.release(to);
                true
            }
        }
    }

    fn attach_network(&mut self, mac: Option<[u8; 6]>) -> Result<Option<Cap>, SysError> {
        let Some(mac) = mac else { return Ok(None) };
        self.mac = mac.iter().rev().fold(0, |all, b| all << 8 | *b as u64);
        let cap = self.objects.create_device(Device::Network).ok_or(SysError::NoMemory)?;
        Ok(Some(cap))
    }

    /// Tells the console task that a message is waiting for it.
    pub fn note_sent(&mut self, endpoint: u32) {
        if self.console.is_some_and(|c| c.object == endpoint) {
            self.device_events |= EVENT_CONSOLE;
            self.deliver_device_events();
        }
    }

    /// Wakes the task at the front of `number`'s queue, if it is blocked on that disk.
    pub fn wake_next_disk_waiter(&mut self, number: usize) {
        let (wait_id, front) = (self.disks[number].wait_id, self.disks[number].waiters.front().copied());
        if let Some(pid) = front {
            self.wake_disk_task(pid, wait_id);
        }
    }

    fn wake_disk_task(&mut self, pid: u32, wait_id: u32) {
        if let Some(slot) = self.slot_of(pid) {
            if let Some(p) = self.procs[slot].as_mut().filter(|p| p.blocked_on[0] == Some(wait_id)) {
                p.blocked_on = [None; 2];
                self.sched.set_state(p.pid, TaskState::Ready);
            }
        }
    }

    /// Lets waiting programs look at the disk again, and collects requests of programs
    /// that ended meanwhile.
    pub fn settle_disk(&mut self) {
        for i in 0..self.disks.len() {
            self.collect_abandoned_request(i);
            let (wait_id, owner) = (self.disks[i].wait_id, self.disks[i].owner);
            match owner {
                Some(pid) if pid != NOBODY => self.wake_disk_task(pid, wait_id),
                Some(_) => {}
                None => self.wake_next_disk_waiter(i),
            }
        }
    }

    /// Whether `pid` was started by `ancestor`, or by a program it started, and so on.
    fn descends(&self, mut pid: u32, ancestor: u32) -> bool {
        // Parents are older than their children, so this ends.
        while let Some(slot) = self.slot_of(pid) {
            pid = self.procs[slot].as_ref().map_or(NOBODY, |p| p.parent);
            if pid == ancestor {
                return pid != NOBODY;
            }
        }
        false
    }

    /// Ends `pid` if `ancestor` started it, with `all` that it has started itself. If it is
    /// running on another CPU, it ends as soon as that CPU has taken the signal.
    pub fn kill(&mut self, ancestor: u32, pid: u32, all: bool) -> Result<(), SysError> {
        if !self.descends(pid, ancestor) {
            return Err(SysError::NotFound);
        }
        let slot = self.slot_of(pid).ok_or(SysError::NotFound)?;
        if self.procs[slot].as_ref().expect("found").space.is_none() {
            return Ok(()); // Already ended.
        }
        // All of them are marked before the first one ends: that takes a while, others use the
        // kernel meanwhile, and a program that is ending cannot start another one. They are
        // remembered by number, because once their parent is gone they belong to somebody else.
        let mut doomed = [None; MAX_PROCS];
        for (other, number) in doomed.iter_mut().enumerate() {
            let runs = self.procs[other].as_ref().filter(|p| p.space.is_some()).map(|p| p.pid);
            *number = runs.filter(|p| *p == pid || all && self.descends(*p, pid));
            if number.is_some() {
                self.procs[other].as_mut().expect("runs").ending.get_or_insert(STATUS_KILLED);
            }
        }
        for pid in doomed.into_iter().flatten() {
            // It may have ended by itself meanwhile.
            let slot = self.slot_of(pid);
            if let Some(slot) = slot.filter(|s| self.procs[*s].as_ref().is_some_and(|p| p.space.is_some())) {
                self.end_program(slot, STATUS_KILLED);
            }
        }
        Ok(())
    }

    /// Ends a program with all its threads. Those that run on other CPUs end at their next
    /// trap, which is requested here; the last one then frees what the program had.
    fn end_program(&mut self, leader: usize, status: u64) {
        let p = self.procs[leader].as_mut().expect("live program");
        let status = *p.ending.get_or_insert(status);
        let me = cpu_id();
        let current = self.cpus[me].current;
        let mut still_running = false;
        // The thread that this CPU runs, if it is one of them and not the first.
        let mut own_thread = None;
        for slot in 0..MAX_PROCS {
            if !self.belongs_to(slot, leader) {
                continue;
            }
            let elsewhere = (0..MAX_CPUS).find(|c| *c != me && self.cpus[*c].current == Some(slot));
            let p = self.procs[slot].as_mut().expect("belongs to it");
            match elsewhere {
                Some(cpu) => {
                    p.killed = true;
                    still_running = true;
                    arch::signal(HARDWARE_ID[cpu].load(Ordering::Relaxed), Signal::Reschedule);
                }
                None if slot != leader && current == Some(slot) => own_thread = Some(slot),
                None if slot != leader => self.remove_thread(slot),
                None => {
                    // Nothing wakes it any more.
                    p.killed = false;
                    p.blocked_on = [None; 2];
                    p.futex = None;
                    p.waiting_for = None;
                    self.sched.set_state(p.pid, TaskState::Blocked);
                }
            }
        }
        if !still_running {
            // Only once its memory is free does anybody hear of the end. Nothing runs or
            // changes the program meanwhile: nobody ends one that has no memory.
            let space = self.procs[leader].as_mut().and_then(|p| p.space.take());
            if let Some(space) = space {
                if own_thread.is_some() || current == Some(leader) {
                    unsafe { mmu::activate(mmu::kernel_root()) };
                }
                self.unlocked(|| space.destroy());
            }
        }
        // Last, because its stack is in use until the switch.
        own_thread.into_iter().for_each(|slot| self.remove_thread(slot));
        if !still_running {
            self.terminate(leader, status);
        }
    }

    /// Returns `true` if the current task ended; the caller must then switch.
    /// Whether the current program is about to be ended, which others can decide while the
    /// kernel is unlocked. It must not start anything any more.
    pub fn is_ending(&mut self) -> bool {
        self.current_proc().ending.is_some()
    }

    fn end_if_killed(&mut self) -> bool {
        let slot = self.cpus[cpu_id()].current;
        match slot.filter(|s| self.procs[*s].as_ref().is_some_and(|p| p.killed)) {
            None => false,
            Some(slot) => {
                self.end_program(self.leader_of(slot), STATUS_KILLED);
                true
            }
        }
    }

    /// Ends the current process. The caller must follow with [`Self::switch`].
    pub fn terminate_current(&mut self, status: u64) {
        self.end_program(self.leader_of(self.current_slot()), status);
    }

    /// Frees everything a process owns besides its memory, which is gone, and reports `status`
    /// to its parent. The process must not be running on another CPU, and its threads must
    /// be gone.
    fn terminate(&mut self, slot: usize, status: u64) {
        let p = self.procs[slot].as_mut().expect("live task");
        let (pid, parent, adopted) = (p.pid, p.parent, p.adopted);
        p.killed = false;
        p.blocked_on = [None; 2];
        self.abandon_disk(pid);
        let p = self.procs[slot].as_mut().expect("live task");
        p.exit_status = Some(status);
        let caps = core::mem::take(&mut p.caps);
        let mapped = core::mem::take(&mut p.mapped);
        let watcher = p.watcher.take();
        let mut last_words = core::mem::take(&mut p.last_words);
        self.sched.remove(pid);
        for e in caps.entries() {
            self.release(Cap {
                object: e.object_id as u32,
                rights: e.rights,
            });
        }
        watcher.into_iter().for_each(|cap| self.release(cap));
        for Mapping { object, .. } in mapped {
            self.release(Cap {
                object,
                rights: Rights::NONE,
            });
        }

        // Orphans go to the next parent up. Nobody waits for them any more.
        for other in self.procs.iter_mut() {
            if let Some(o) = other.as_mut().filter(|o| o.parent == pid) {
                o.parent = parent;
                o.adopted = true;
                if o.exit_status.is_some() {
                    *other = None;
                }
            }
        }

        // Only a thread of the parent can be waiting for this program.
        if let Some(waiter) = self.procs.iter_mut().flatten().find(|p| p.waiting_for == Some(pid)) {
            waiter.waiting_for = None;
            unsafe { (*waiter.frame).set_status(status) };
            self.sched.set_state(waiter.pid, TaskState::Ready);
            self.procs[slot] = None;
            return;
        }
        let parent_slot = if parent == 0 { None } else { self.slot_of(parent) };
        match parent_slot.and_then(|s| self.procs[s].as_mut()) {
            None => self.procs[slot] = None,
            Some(pp) => {
                let mut keep = !adopted;
                // Without a watcher, keep the status until the parent asks for it.
                if let Some(to) = pp.watcher {
                    last_words.extend_from_slice(&[notice::ENDED, 0, 0, 0]);
                    last_words.extend_from_slice(&pid.to_le_bytes());
                    last_words.extend_from_slice(&status.to_le_bytes());
                    let message = Message {
                        sender: 0,
                        label: 0,
                        data: last_words,
                        cap: None,
                    };
                    // If the parent does not keep up, it can still use `Wait`.
                    if self.objects.post_notice(to.object, MAX_PROCS, message) {
                        self.wake_blocked(Some(to.object));
                        keep = false;
                    }
                }
                if !keep {
                    self.procs[slot] = None;
                }
            }
        }
    }
}

/// A disk that programs can use, one request at a time.
pub struct SharedDisk {
    pub disk: Disk,
    /// Internal object ID waiters block on.
    pub wait_id: u32,
    /// Whose request it is working on; [`NOBODY`] if that program is gone.
    pub owner: Option<u32>,
    /// Window capability object that started the active request.
    pub owner_window: u32,
    /// Waiting task PIDs in FIFO order so no window can starve another.
    pub waiters: VecDeque<u32>,
}

/// A capability's bounded sector window onto `Kernel::disks[disk]`.
pub struct DiskWindow {
    /// Stands for it in capabilities.
    pub object: u32,
    pub disk: usize,
    pub first: u64,
    pub sectors: u64,
}

fn stack_size(elf: &Elf) -> u64 {
    elf.stack_size().unwrap_or(0).clamp(layout::STACK_SIZE, layout::MAX_STACK_SIZE)
}

fn load(space: &mut AddressSpace, pages: &mut EmptyPages, elf: &Elf) -> bool {
    for seg in elf.segments() {
        let Ok(seg) = seg else { return false };
        let access = match (seg.exec, seg.write) {
            (true, _) => Access::Execute,
            (_, true) => Access::ReadWrite,
            _ => Access::ReadOnly,
        };
        for page in 0..(seg.mem_size as usize).div_ceil(PAGE_SIZE) {
            let offset = page * PAGE_SIZE;
            let Some(phys) = space.map_new(pages, seg.vaddr + offset as u64, access) else {
                return false;
            };
            if let Some(rest) = seg.data.get(offset..) {
                let n = rest.len().min(PAGE_SIZE);
                unsafe { core::ptr::copy_nonoverlapping(rest.as_ptr(), phys as *mut u8, n) };
            }
            if seg.exec {
                mmu::sync_code(phys);
            }
        }
    }
    (1..=stack_size(elf).div_ceil(PAGE_SIZE as u64)).all(|i| {
        let va = layout::STACK_TOP - i * PAGE_SIZE as u64;
        space.map_new(pages, va, Access::ReadWrite).is_some()
    })
}
