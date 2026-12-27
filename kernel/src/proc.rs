//! Processes: program loading, preemptive switching on every CPU, and fault isolation.
//!
//! The desktop runs as a kernel task alongside user processes. `EnergyScheduler`
//! decides who runs; a switch simply resumes a different saved [`TrapFrame`].
//! All of this state is guarded by one lock, held only for short, bounded work.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use new_os_abi::caps::CapabilityTable;
use new_os_abi::syscall::{layout, SysError, SyscallNumber, STATUS_FAULT};
use new_os_abi::{CapabilityHandle, PowerProfile, Rights};
use new_os_hal::elf::Elf;
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::objects::{Cap, ObjectStore};
use new_os_hal::scheduler::{EnergyScheduler, TaskClass, TaskState};
use new_os_hal::TicklessTimer;

use crate::interrupts::TrapFrame;
use crate::kalloc::{self, FRAMES};
use crate::lock::{irq_restore, irq_save, TicketLock};
use crate::mmu::{self, Access, AddressSpace};
use crate::serial::kprintln;
use crate::smp::{self, cpu_id, MAX_CPUS};
use crate::timer::{self, ArmGenericTimer};
use crate::gic;

include!(concat!(env!("OUT_DIR"), "/apps.rs"));

const MAX_PROCS: usize = 32;
pub const MAX_CAPS: usize = 32;
const KSTACK_SIZE: usize = 16 * 1024;
const TIME_SLICE_NS: u64 = 10_000_000;
/// The boot context, which becomes the desktop.
const DESKTOP_SLOT: usize = 0;
const DESKTOP_PID: u32 = 1;
/// Kernel-only call used by [`wait_devices`]; rejected when it comes from a program.
const WAIT_DEVICES: u64 = 0x1000;

#[repr(C, align(16))]
struct KernelStacks(UnsafeCell<[[u8; KSTACK_SIZE]; MAX_PROCS]>);
// Each stack is only used by the task in the matching slot.
unsafe impl Sync for KernelStacks {}
static KSTACKS: KernelStacks = KernelStacks(UnsafeCell::new([[0; KSTACK_SIZE]; MAX_PROCS]));

pub(crate) struct Proc {
    pub pid: u32,
    /// 0 when nobody will collect the exit status.
    pub parent: u32,
    pub name: &'static str,
    /// `None` for kernel tasks and for exited processes awaiting `Wait`.
    pub space: Option<AddressSpace>,
    pub frame: *mut TrapFrame,
    pub waiting_for: Option<u32>,
    pub exit_status: Option<u64>,
    pub heap_next: u64,
    pub caps: CapabilityTable<MAX_CAPS>,
    /// Shared-memory objects mapped into `space`; each entry holds a reference.
    pub mapped: Vec<u32>,
    /// Endpoint this task is blocked on.
    pub blocked_on: Option<u32>,
    /// Device interrupts this kernel task is sleeping for.
    wait_mask: u32,
}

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
    /// Device interrupts nobody has collected yet.
    device_events: u32,
}

/// Guards `KERNEL`. Released from assembly at the end of every trap.
pub static KERNEL_LOCK: TicketLock = TicketLock::new();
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
    next_pid: DESKTOP_PID + 1,
    running: false,
    device_events: 0,
}));

static RAM_BYTES: AtomicUsize = AtomicUsize::new(0);
/// Hardware ids of online CPUs, readable without the lock (for panics).
static AFFINITY: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];

/// Takes the kernel lock for the rest of this trap.
fn lock_for_trap() -> &'static mut Kernel {
    KERNEL_LOCK.acquire();
    unsafe { &mut *KERNEL.0.get() }
}

/// Runs `f` with the kernel locked. Must not be nested.
fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> R {
    let daif = irq_save();
    KERNEL_LOCK.acquire();
    let k = unsafe { &mut *KERNEL.0.get() };
    let result = f(k);
    k.dispatch();
    unsafe {
        KERNEL_LOCK.release();
        irq_restore(daif);
    }
    result
}

/// Hands `[start, end)` to the frame allocator, keeping `reserved` out of it.
///
/// # Safety
/// See [`kalloc::init`].
pub unsafe fn init_memory(start: usize, end: usize, reserved: (usize, usize)) {
    RAM_BYTES.store(end - mmu::RAM_BASE, Ordering::Relaxed);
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
        let idle = frame_below(smp::idle_stack_top(0));
        unsafe {
            idle.write(core::mem::zeroed());
            (*idle).elr = idle_loop as *const () as u64;
            (*idle).spsr = 0x345; // EL1h, IRQs enabled
        }
        k.procs[DESKTOP_SLOT] = Some(Proc::new(DESKTOP_PID, 0, "desktop"));
        k.sched.spawn(DESKTOP_PID, TaskClass::Foreground);
        k.sched.set_state(DESKTOP_PID, TaskState::Running);
        k.cpus[0].idle_frame = idle;
        k.cpus[0].current = Some(DESKTOP_SLOT);
        k.set_online(0);
        k.running = true;
    });
}

/// Secondary CPUs end up here: announce this CPU, then run tasks as they appear.
pub fn run_idle_cpu() -> ! {
    with_kernel(|k| k.set_online(cpu_id()));
    unsafe {
        // The first trap records this context as the CPU's idle task.
        core::arch::asm!(
            "msr daifclr, #2",
            "svc #0",
            in("x8") SyscallNumber::Yield as u64,
            lateout("x0") _,
        );
    }
    idle_loop()
}

extern "C" fn idle_loop() -> ! {
    loop {
        unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
    }
}

pub fn is_online(cpu: usize) -> bool {
    AFFINITY[cpu].load(Ordering::Acquire) != u64::MAX
}

pub fn cpu_count() -> usize {
    (0..MAX_CPUS).filter(|c| is_online(*c)).count()
}

/// Stops every other CPU. Used by the panic handler, so it takes no locks.
pub fn halt_other_cpus() {
    let me = smp::affinity();
    for a in &AFFINITY {
        let a = a.load(Ordering::Acquire);
        if a != u64::MAX && a != me {
            gic::send_sgi(gic::SGI_HALT, a);
        }
    }
}

/// Starts an embedded program from the kernel.
pub fn spawn(name: &str) -> Result<u32, SysError> {
    with_kernel(|k| k.spawn(name, 0, 0, None))
}

/// Calls `f(pid, name)` for every live process.
pub fn for_each(mut f: impl FnMut(u32, &str)) {
    with_kernel(|k| {
        for p in k.procs.iter().flatten().filter(|p| p.exit_status.is_none()) {
            f(p.pid, p.name);
        }
    });
}

/// Blocks the calling kernel task, letting other tasks run or the CPU sleep.
pub fn sleep_ns(ns: u64) {
    kernel_call(SyscallNumber::SleepNs as u64, ns, 0);
}

/// Sleeps until a device in `mask` (see `virtio::irq_bit`) has interrupted since the
/// last call, or `timeout_ns` passes. May return early; callers re-check their device.
pub fn wait_devices(mask: u32, timeout_ns: u64) {
    if AFFINITY[0].load(Ordering::Acquire) == u64::MAX {
        core::hint::spin_loop(); // Still booting: no scheduler yet.
        return;
    }
    kernel_call(WAIT_DEVICES, mask as u64, timeout_ns);
}

fn kernel_call(number: u64, a0: u64, a1: u64) {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") a0 => _,
            in("x1") a1,
        );
    }
}

fn frame_below(stack_top: usize) -> *mut TrapFrame {
    (stack_top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame
}

/// Timer, device or reschedule interrupt: wakes tasks and resumes the next one.
/// Returns with the kernel lock held, like every trap entry below.
pub fn on_interrupt(frame: *mut TrapFrame, device: Option<u32>) -> *mut TrapFrame {
    let k = lock_for_trap();
    k.device_events |= device.unwrap_or(0);
    if !k.running {
        return frame;
    }
    if device.is_some() {
        k.deliver_device_events();
    }
    k.switch(frame)
}

/// Kills the current user process after a CPU fault and carries on.
pub fn fault(frame: *mut TrapFrame, class: u64, far: u64) -> *mut TrapFrame {
    let k = lock_for_trap();
    let p = k.current_proc();
    kprintln!(
        "[proc] killed {} (pid {}): fault class={:#x} pc={:#x} addr={:#x}",
        p.name,
        p.pid,
        class,
        unsafe { (*frame).elr },
        far
    );
    k.terminate_current(STATUS_FAULT | class);
    k.switch(frame)
}

pub fn syscall(frame: *mut TrapFrame) -> *mut TrapFrame {
    let k = lock_for_trap();
    let f = unsafe { &mut *frame };
    if k.cpus[cpu_id()].current.is_none() {
        return k.switch(frame); // An idle CPU asking for work.
    }
    if f.x[8] == WAIT_DEVICES && k.current_proc().space.is_none() {
        return k.wait_for_devices(f);
    }
    k.handle_syscall(f)
}

impl Proc {
    fn new(pid: u32, parent: u32, name: &'static str) -> Self {
        Self {
            pid,
            parent,
            name,
            space: None,
            frame: core::ptr::null_mut(),
            waiting_for: None,
            exit_status: None,
            heap_next: layout::HEAP_BASE,
            caps: CapabilityTable::new(),
            mapped: Vec::new(),
            blocked_on: None,
            wait_mask: 0,
        }
    }
}

impl Kernel {
    pub fn current_proc(&mut self) -> &mut Proc {
        let slot = self.current_slot();
        self.procs[slot].as_mut().expect("current task")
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
        AFFINITY[cpu].store(smp::affinity(), Ordering::Release);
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

        let (ttbr0, resume) = match self.cpus[me].current {
            None => (mmu::kernel_ttbr0(), self.cpus[me].idle_frame),
            Some(slot) => {
                let p = self.procs[slot].as_mut().expect("scheduled task");
                p.wait_mask = 0;
                self.sched.set_state(p.pid, TaskState::Running);
                let ttbr0 = p.space.as_ref().map(|s| s.ttbr0());
                (ttbr0.unwrap_or_else(mmu::kernel_ttbr0), p.frame)
            }
        };
        unsafe { mmu::activate(ttbr0) };

        // Tickless: wake only for the next sleeper, or to share the CPU (see `dispatch`).
        self.cpus[me].deadline = self.sched.next_timer_deadline_ns();
        ArmGenericTimer::init().set_next_deadline_ns(self.cpus[me].deadline);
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
                    gic::send_sgi(gic::SGI_RESCHEDULE, AFFINITY[i].load(Ordering::Relaxed));
                }
                waiting -= 1;
            }
        }
        if waiting > 0 {
            let slice_end = timer::now_ns() + TIME_SLICE_NS;
            if self.cpus[me].deadline.map_or(true, |d| d > slice_end) {
                self.cpus[me].deadline = Some(slice_end);
                ArmGenericTimer::init().set_next_deadline_ns(Some(slice_end));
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
        let (mask, timeout) = (f.x[0] as u32, f.x[1]);
        if self.device_events & mask != 0 {
            self.device_events &= !mask;
            return f;
        }
        let p = self.current_proc();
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

    /// Starts a program. `grant` is copied into it as its first capability.
    pub fn spawn(
        &mut self,
        name: &str,
        arg: u64,
        parent: u32,
        grant: Option<Cap>,
    ) -> Result<u32, SysError> {
        let &(name, image) = APPS
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or(SysError::NotFound)?;
        let slot = self
            .procs
            .iter()
            .position(Option::is_none)
            .ok_or(SysError::NoMemory)?;
        let elf = Elf::parse(image, layout::IMAGE_BASE, layout::HEAP_BASE)
            .map_err(|_| SysError::Invalid)?;
        let pid = self.next_pid;
        let mut p = Proc::new(pid, parent, name);
        {
            let mut frames = FRAMES.lock();
            let mut space =
                AddressSpace::new(&mut frames, slot as u16 + 1).ok_or(SysError::NoMemory)?;
            if !load(&mut space, &mut frames, &elf) {
                space.destroy(&mut frames);
                return Err(SysError::NoMemory);
            }
            p.space = Some(space);
        }
        if !self.sched.spawn(pid, TaskClass::Foreground) {
            if let Some(space) = p.space.take() {
                space.destroy(&mut FRAMES.lock());
            }
            return Err(SysError::NoMemory);
        }
        self.next_pid += 1;

        let frame = frame_below(KSTACKS.0.get() as usize + (slot + 1) * KSTACK_SIZE);
        unsafe {
            // All registers zero, SPSR = EL0 with interrupts enabled.
            frame.write(core::mem::zeroed());
            (*frame).x[0] = arg;
            (*frame).elr = elf.entry;
            (*frame).sp_el0 = layout::STACK_TOP;
        }
        if let Some(cap) = grant {
            let handle = p.caps.insert(cap.object as u64, cap.rights);
            self.objects.retain(cap);
            unsafe { (*frame).x[1] = handle.expect("empty table").0 };
        }
        p.frame = frame;
        self.procs[slot] = Some(p);
        Ok(pid)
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
            if p.blocked_on.is_some() && (object.is_none() || p.blocked_on == object) {
                p.blocked_on = None;
                self.sched.set_state(p.pid, TaskState::Ready);
            }
        }
    }

    /// Frees everything the current process owns and reports `status` to its parent.
    /// The caller must follow with [`Self::switch`].
    pub fn terminate_current(&mut self, status: u64) {
        let slot = self.current_slot();
        let p = self.procs[slot].as_mut().expect("current task");
        let (pid, parent) = (p.pid, p.parent);
        if let Some(space) = p.space.take() {
            unsafe { mmu::activate(mmu::kernel_ttbr0()) };
            space.destroy(&mut FRAMES.lock());
        }
        p.exit_status = Some(status);
        let caps = core::mem::take(&mut p.caps);
        let mapped = core::mem::take(&mut p.mapped);
        self.sched.remove(pid);
        for e in caps.entries() {
            self.release(Cap {
                object: e.object_id as u32,
                rights: e.rights,
            });
        }
        for object in mapped {
            self.release(Cap {
                object,
                rights: Rights::NONE,
            });
        }

        // Orphans: nobody can wait for them any more.
        for other in self.procs.iter_mut() {
            if let Some(o) = other.as_mut().filter(|o| o.parent == pid) {
                o.parent = 0;
                if o.exit_status.is_some() {
                    *other = None;
                }
            }
        }

        let parent_slot = if parent == 0 { None } else { self.slot_of(parent) };
        match parent_slot.and_then(|s| self.procs[s].as_mut()) {
            None => self.procs[slot] = None,
            Some(pp) if pp.waiting_for == Some(pid) => {
                pp.waiting_for = None;
                unsafe { (*pp.frame).x[0] = status };
                self.sched.set_state(parent, TaskState::Ready);
                self.procs[slot] = None;
            }
            Some(_) => {} // Keep the status until the parent asks for it.
        }
    }
}

fn load(
    space: &mut AddressSpace,
    frames: &mut new_os_hal::frames::FrameAllocator<'static>,
    elf: &Elf,
) -> bool {
    for seg in elf.segments() {
        let Ok(seg) = seg else { return false };
        let access = match (seg.exec, seg.write) {
            (true, _) => Access::Execute,
            (_, true) => Access::ReadWrite,
            _ => Access::ReadOnly,
        };
        for page in 0..(seg.mem_size as usize).div_ceil(PAGE_SIZE) {
            let offset = page * PAGE_SIZE;
            let Some(phys) = space.map_new(frames, seg.vaddr + offset as u64, access) else {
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
    (1..=layout::STACK_SIZE / PAGE_SIZE as u64).all(|i| {
        let va = layout::STACK_TOP - i * PAGE_SIZE as u64;
        space.map_new(frames, va, Access::ReadWrite).is_some()
    })
}
