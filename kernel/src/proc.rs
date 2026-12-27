//! Processes: program loading, preemptive switching, system calls and fault isolation.
//!
//! The desktop runs as a kernel task alongside user processes. `EnergyScheduler`
//! decides who runs; a switch simply resumes a different saved [`TrapFrame`].

use core::cell::UnsafeCell;

use new_os_abi::syscall::{layout, SysError, SyscallNumber, STATUS_FAULT};
use new_os_abi::PowerProfile;
use new_os_hal::elf::Elf;
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::scheduler::{EnergyScheduler, TaskClass, TaskState};
use new_os_hal::{SerialPort, TicklessTimer};

use crate::interrupts::TrapFrame;
use crate::mmu::{self, Access, AddressSpace, Frames};
use crate::serial::{kprintln, Pl011Serial};
use crate::timer::ArmGenericTimer;

include!(concat!(env!("OUT_DIR"), "/apps.rs"));

const MAX_PROCS: usize = 16;
const KSTACK_SIZE: usize = 16 * 1024;
const TIME_SLICE_NS: u64 = 10_000_000;
const NAME_LEN: usize = 16;
/// Slot 0 is the idle loop; slot 1 is the boot context, which becomes the desktop.
const IDLE: usize = 0;
const DESKTOP: usize = 1;
const DESKTOP_PID: u32 = 1;

#[repr(C, align(16))]
struct KernelStacks(UnsafeCell<[[u8; KSTACK_SIZE]; MAX_PROCS]>);
// Each stack is only used by the task in the matching slot.
unsafe impl Sync for KernelStacks {}
static KSTACKS: KernelStacks = KernelStacks(UnsafeCell::new([[0; KSTACK_SIZE]; MAX_PROCS]));

struct Proc {
    pid: u32,
    /// 0 when nobody will collect the exit status.
    parent: u32,
    name: &'static str,
    /// `None` for kernel tasks and for exited processes awaiting `Wait`.
    space: Option<AddressSpace>,
    frame: *mut TrapFrame,
    waiting_for: Option<u32>,
    exit_status: Option<u64>,
    heap_next: u64,
}

struct Kernel {
    frames: Frames,
    sched: EnergyScheduler,
    procs: [Option<Proc>; MAX_PROCS],
    current: usize,
    next_pid: u32,
    running: bool,
    ram_bytes: usize,
}

struct KernelCell(UnsafeCell<Kernel>);
// Only reachable through `with_kernel` (IRQs masked, single core).
unsafe impl Sync for KernelCell {}
static KERNEL: KernelCell = KernelCell(UnsafeCell::new(Kernel {
    frames: Frames::empty(),
    sched: EnergyScheduler::new(PowerProfile::Balanced),
    procs: [const { None }; MAX_PROCS],
    current: DESKTOP,
    next_pid: DESKTOP_PID + 1,
    running: false,
    ram_bytes: 0,
}));

/// Runs `f` with interrupts masked. Must not be nested.
fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> R {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", "msr daifset, #2", out(reg) daif, options(nostack));
        let result = f(&mut *KERNEL.0.get());
        core::arch::asm!("msr daif, {}", in(reg) daif, options(nostack));
        result
    }
}

/// Hands `[start, end)` to the frame allocator, keeping `reserved` out of it.
pub fn init_memory(start: usize, end: usize, reserved: (usize, usize)) {
    with_kernel(|k| {
        k.ram_bytes = end - mmu::RAM_BASE;
        k.frames.init(start, end);
        k.frames.reserve(reserved.0, reserved.1);
    });
}

/// `(free, total)` bytes of RAM; the difference includes the kernel itself.
pub fn memory() -> (usize, usize) {
    with_kernel(|k| (k.frames.free_frames() * PAGE_SIZE, k.ram_bytes))
}

/// Turns the calling boot context into the desktop task and starts multitasking.
pub fn start() {
    with_kernel(|k| {
        let idle = kernel_stack_frame(IDLE);
        unsafe {
            idle.write(core::mem::zeroed());
            (*idle).elr = idle_loop as *const () as u64;
            (*idle).spsr = 0x345; // EL1h, IRQs enabled
        }
        for (slot, pid, name, frame) in [
            (IDLE, 0, "idle", idle),
            (DESKTOP, DESKTOP_PID, "desktop", core::ptr::null_mut()),
        ] {
            k.procs[slot] = Some(Proc {
                pid,
                parent: 0,
                name,
                space: None,
                frame,
                waiting_for: None,
                exit_status: None,
                heap_next: 0,
            });
        }
        k.sched.spawn(DESKTOP_PID, TaskClass::Foreground);
        k.running = true;
    });
}

/// Starts an embedded program from the kernel.
pub fn spawn(name: &str) -> Result<u32, SysError> {
    with_kernel(|k| k.spawn(name, 0, 0))
}

/// Calls `f(pid, name)` for every live process.
pub fn for_each(mut f: impl FnMut(u32, &str)) {
    with_kernel(|k| {
        for p in k.procs[DESKTOP..].iter().flatten() {
            if p.exit_status.is_none() {
                f(p.pid, p.name);
            }
        }
    });
}

/// Blocks the calling kernel task, letting other tasks run or the CPU sleep.
pub fn sleep_ns(ns: u64) {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SyscallNumber::SleepNs as u64,
            inlateout("x0") ns => _,
        );
    }
}

extern "C" fn idle_loop() -> ! {
    loop {
        unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
    }
}

fn kernel_stack_frame(slot: usize) -> *mut TrapFrame {
    let top = KSTACKS.0.get() as usize + (slot + 1) * KSTACK_SIZE;
    (top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame
}

/// Timer interrupt entry: resumes the next runnable task.
pub fn reschedule(frame: *mut TrapFrame) -> *mut TrapFrame {
    with_kernel(|k| if k.running { k.switch(frame) } else { frame })
}

/// Kills the current user process after a CPU fault and carries on.
pub fn fault(frame: *mut TrapFrame, class: u64, far: u64) -> *mut TrapFrame {
    with_kernel(|k| {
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
    })
}

pub fn syscall(frame: *mut TrapFrame) -> *mut TrapFrame {
    with_kernel(|k| {
        let f = unsafe { &mut *frame };
        let (a0, a1, a2) = (f.x[0], f.x[1], f.x[2]);
        let result = match SyscallNumber::from_raw(f.x[8]) {
            Some(SyscallNumber::Write) => k.write(a0, a1),
            Some(SyscallNumber::Spawn) => k.spawn_from_user(a0, a1, a2),
            Some(SyscallNumber::GetPid) => Ok(k.current_proc().pid as u64),
            Some(SyscallNumber::MapMem) => k.map_memory(a0),
            Some(SyscallNumber::TimeNs) => Ok(ArmGenericTimer::init().now_ns()),
            Some(SyscallNumber::MemFree) => Ok((k.frames.free_frames() * PAGE_SIZE) as u64),
            Some(SyscallNumber::Exit) => {
                k.terminate_current(a0 & 0xFFFF_FFFF);
                return k.switch(frame);
            }
            Some(SyscallNumber::Yield) => {
                f.x[0] = 0;
                return k.switch(frame);
            }
            Some(SyscallNumber::SleepNs) => {
                f.x[0] = 0;
                let wake_at_ns = ArmGenericTimer::init().now_ns().saturating_add(a0);
                let pid = k.current_proc().pid;
                k.sched.set_state(pid, TaskState::Sleeping { wake_at_ns });
                return k.switch(frame);
            }
            Some(SyscallNumber::Wait) => match k.wait(a0) {
                Ok(Some(status)) => Ok(status),
                Ok(None) => return k.switch(frame), // `x0` is filled in when the child exits
                Err(e) => Err(e),
            },
            Some(
                SyscallNumber::SendIpc | SyscallNumber::RecvIpc | SyscallNumber::MapShmem,
            ) => Err(SysError::Unsupported),
            None => Err(SysError::Invalid),
        };
        f.x[0] = result.unwrap_or_else(|e| e as u64);
        frame
    })
}

impl Kernel {
    fn current_proc(&mut self) -> &mut Proc {
        self.procs[self.current].as_mut().expect("current task")
    }

    fn slot_of(&self, pid: u32) -> Option<usize> {
        self.procs
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| p.pid == pid))
    }

    /// Saves the current task's frame and returns the frame of the next task.
    fn switch(&mut self, frame: *mut TrapFrame) -> *mut TrapFrame {
        // The current slot is empty if the task just exited.
        let current_pid = match self.procs[self.current].as_mut() {
            Some(p) => {
                p.frame = frame;
                p.pid
            }
            None => 0,
        };
        let mut timer = ArmGenericTimer::init();
        let now = timer.now_ns();
        self.sched.wake_expired(now);
        let next = self.sched.pick_next_after(current_pid);
        self.current = next.and_then(|pid| self.slot_of(pid)).unwrap_or(IDLE);

        // Tickless: only cut the slice short if someone else wants the CPU.
        let mut deadline = self.sched.next_timer_deadline_ns();
        if self.sched.runnable_count() > 1 {
            let slice_end = now.saturating_add(TIME_SLICE_NS);
            deadline = Some(deadline.map_or(slice_end, |d| d.min(slice_end)));
        }
        timer.set_next_deadline_ns(deadline);

        let p = self.current_proc();
        let ttbr0 = p.space.as_ref().map_or_else(mmu::kernel_ttbr0, |s| s.ttbr0());
        let frame = p.frame;
        unsafe { mmu::activate(ttbr0) };
        frame
    }

    fn spawn(&mut self, name: &str, arg: u64, parent: u32) -> Result<u32, SysError> {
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
        let mut space =
            AddressSpace::new(&mut self.frames, slot as u16 + 1).ok_or(SysError::NoMemory)?;
        if !load(&mut space, &mut self.frames, &elf) {
            space.destroy(&mut self.frames);
            return Err(SysError::NoMemory);
        }
        let pid = self.next_pid;
        if !self.sched.spawn(pid, TaskClass::Foreground) {
            space.destroy(&mut self.frames);
            return Err(SysError::NoMemory);
        }
        self.next_pid += 1;

        let frame = kernel_stack_frame(slot);
        unsafe {
            // All registers zero, SPSR = EL0 with interrupts enabled.
            frame.write(core::mem::zeroed());
            (*frame).x[0] = arg;
            (*frame).elr = elf.entry;
            (*frame).sp_el0 = layout::STACK_TOP;
        }
        self.procs[slot] = Some(Proc {
            pid,
            parent,
            name,
            space: Some(space),
            frame,
            waiting_for: None,
            exit_status: None,
            heap_next: layout::HEAP_BASE,
        });
        Ok(pid)
    }

    fn copy_in(&mut self, ptr: u64, out: &mut [u8]) -> Result<(), SysError> {
        match &self.current_proc().space {
            Some(space) if space.copy_in(ptr, out) => Ok(()),
            _ => Err(SysError::Fault),
        }
    }

    fn write(&mut self, ptr: u64, len: u64) -> Result<u64, SysError> {
        // Short writes are allowed; this bounds time spent with interrupts masked.
        let mut buf = [0u8; 256];
        let n = len.min(buf.len() as u64) as usize;
        self.copy_in(ptr, &mut buf[..n])?;
        let mut serial = Pl011Serial::attach();
        for &b in &buf[..n] {
            if b == b'\n' {
                serial.write_byte(b'\r');
            }
            serial.write_byte(b);
        }
        Ok(n as u64)
    }

    fn spawn_from_user(&mut self, ptr: u64, len: u64, arg: u64) -> Result<u64, SysError> {
        let mut buf = [0u8; NAME_LEN];
        let name = buf
            .get_mut(..usize::try_from(len).map_err(|_| SysError::Invalid)?)
            .ok_or(SysError::NotFound)?;
        self.copy_in(ptr, name)?;
        let name = core::str::from_utf8(name).map_err(|_| SysError::NotFound)?;
        let parent = self.current_proc().pid;
        self.spawn(name, arg, parent).map(u64::from)
    }

    fn map_memory(&mut self, bytes: u64) -> Result<u64, SysError> {
        let page = PAGE_SIZE as u64;
        if bytes == 0 {
            return Err(SysError::Invalid);
        }
        let pages = bytes.div_ceil(page);
        let slot = self.current;
        let p = self.procs[slot].as_mut().expect("current task");
        let space = p.space.as_mut().ok_or(SysError::Unsupported)?;
        let start = p.heap_next;
        // Check up front (pages + their tables) so a request never half-succeeds.
        let needed = pages + pages / 512 + 3;
        if pages > (layout::HEAP_END - start) / page || needed > self.frames.free_frames() as u64 {
            return Err(SysError::NoMemory);
        }
        for i in 0..pages {
            space
                .map_new(&mut self.frames, start + i * page, Access::ReadWrite)
                .ok_or(SysError::NoMemory)?;
        }
        p.heap_next = start + pages * page;
        Ok(start)
    }

    /// `Ok(None)` means the caller is now blocked.
    fn wait(&mut self, pid: u64) -> Result<Option<u64>, SysError> {
        let me = self.current_proc().pid;
        let child = u32::try_from(pid)
            .ok()
            .and_then(|pid| self.slot_of(pid))
            .filter(|&s| self.procs[s].as_ref().is_some_and(|p| p.parent == me))
            .ok_or(SysError::NotFound)?;
        if let Some(status) = self.procs[child].as_ref().and_then(|p| p.exit_status) {
            self.procs[child] = None;
            return Ok(Some(status));
        }
        self.current_proc().waiting_for = Some(pid as u32);
        self.sched.set_state(me, TaskState::Blocked);
        Ok(None)
    }

    /// Frees everything the current process owns and reports `status` to its parent.
    /// The caller must follow with [`Self::switch`].
    fn terminate_current(&mut self, status: u64) {
        let slot = self.current;
        let p = self.procs[slot].as_mut().expect("current task");
        let (pid, parent) = (p.pid, p.parent);
        if let Some(space) = p.space.take() {
            unsafe { mmu::activate(mmu::kernel_ttbr0()) };
            space.destroy(&mut self.frames);
        }
        p.exit_status = Some(status);
        self.sched.remove(pid);

        // Orphans: nobody can wait for them any more.
        for other in self.procs.iter_mut() {
            if let Some(o) = other.as_mut().filter(|o| pid != 0 && o.parent == pid) {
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

fn load(space: &mut AddressSpace, frames: &mut Frames, elf: &Elf) -> bool {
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
