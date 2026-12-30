//! System calls. Every argument comes from an untrusted program.

use alloc::vec::Vec;

use new_os_abi::syscall::{
    layout, ProcInfo, SysError, SyscallNumber, DISK_BLOCK, MAX_DISK_RUN, MAX_FRAME, MAX_LABEL,
    MAX_MAP, MAX_MESSAGE, MAX_RANDOM, MAX_SHARED, NAME_LEN, SOUND_PART,
};
use new_os_abi::{CapabilityHandle, Rights};
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::objects::{Cap, Device, IpcError, Message};
use new_os_hal::scheduler::TaskState;
use new_os_hal::SerialPort;

use crate::arch::blk::{Op, SECTORS_PER_BLOCK, SECTOR_SIZE};
use crate::arch::interrupts::TrapFrame;
use crate::kalloc::{EmptyPages, FRAMES};
use crate::arch::mmu::Access;
use crate::proc::{self, cpu_count, Kernel, Loaded, Mapping, SharedDisk, MAX_PROCS, NOBODY};
use crate::serial::{self, Serial};
use crate::arch::{net, random, sound, timer};

/// Frames programs cannot take, so the kernel itself never runs dry.
const KERNEL_RESERVE: usize = 256;
/// A program that has more than this must leave an eighth of all memory to the others.
const LARGE_PROGRAM: usize = (512 << 20) / PAGE_SIZE;
/// More mappings would make finding a free address slow.
const MAX_MAPPINGS: usize = 64;
/// Messages may use half of it, so full memory does not stop programs from talking.
const MESSAGE_RESERVE: usize = KERNEL_RESERVE / 2;

/// Why a call did not produce a result right away.
enum Stop {
    Error(SysError),
    /// Block until something changes on these objects, then run the call again.
    RetryOn([Option<u32>; 2]),
    /// The same, but at most this many nanoseconds in total.
    RetryWithin([Option<u32>; 2], u64),
}

impl From<SysError> for Stop {
    fn from(e: SysError) -> Self {
        Self::Error(e)
    }
}

fn blocked(e: IpcError, endpoint: u32) -> Stop {
    match e {
        IpcError::WouldBlock => Stop::RetryOn([Some(endpoint), None]),
        IpcError::Closed => Stop::Error(SysError::Closed),
        IpcError::WrongKind => Stop::Error(SysError::Invalid),
    }
}

/// Limits the time a call may block; 0 means forever.
fn within<T>(ns: u64, result: Result<T, Stop>) -> Result<T, Stop> {
    result.map_err(|e| match e {
        Stop::RetryOn(objects) if ns != 0 => Stop::RetryWithin(objects, ns),
        e => e,
    })
}

/// Answers calls that need nothing of what the kernel lock guards. Programs ask for the time often.
pub fn without_lock(number: u64) -> Option<[u64; 3]> {
    match SyscallNumber::from_raw(number)? {
        SyscallNumber::TimeNs => Some([timer::now_ns(), timer::unix_seconds(), 0]),
        SyscallNumber::CpuCount => Some([cpu_count() as u64, 0, 0]),
        SyscallNumber::MemFree => {
            let (free, total) = proc::memory();
            Some([free as u64, total as u64, 0])
        }
        _ => None,
    }
}

impl Kernel {
    pub fn handle_syscall(&mut self, f: &mut TrapFrame) -> *mut TrapFrame {
        let [a0, a1, a2, a3, a4] = f.args();
        let one = |v: u64| [v, 0, 0];
        let result: Result<[u64; 3], Stop> = match SyscallNumber::from_raw(f.number()) {
            Some(SyscallNumber::Exit) => {
                self.terminate_current(a0 & 0xFFFF_FFFF);
                return self.switch(f);
            }
            Some(SyscallNumber::Yield) => {
                f.set_status(0);
                return self.switch(f);
            }
            Some(SyscallNumber::SleepNs) => {
                f.set_status(0);
                let wake_at_ns = timer::now_ns().saturating_add(a0);
                let pid = self.current_task().pid;
                self.sched.set_state(pid, TaskState::Sleeping { wake_at_ns });
                return self.switch(f);
            }
            Some(SyscallNumber::ThreadExit) => match self.end_thread(a0) {
                Ok(()) => return self.switch(f),
                Err(e) => Err(e.into()),
            },
            Some(SyscallNumber::FutexWait) => within(a2, self.wait_for_change(a0, a1)),
            Some(SyscallNumber::Wait) => match self.wait(a0) {
                Ok(Some(status)) => Ok(one(status)),
                Ok(None) => return self.switch(f), // the result is filled in when the child exits
                Err(e) => Err(e.into()),
            },
            Some(SyscallNumber::SendIpc) => self.send(a0, a1, a2, a3).map(|_| one(0)),
            Some(SyscallNumber::TrySend) => match self.send(a0, a1, a2, a3) {
                Err(Stop::RetryOn(_)) => Err(SysError::WouldBlock.into()),
                other => other.map(|_| one(0)),
            },
            Some(SyscallNumber::RecvIpc) => within(a3, self.receive(&[a0], a1, a2)),
            Some(SyscallNumber::RecvAny) => within(a4, self.receive(&[a0, a1], a2, a3)),
            Some(SyscallNumber::DiskRead) => self.disk_io(Op::Read, a0, a1, a2, a3),
            Some(SyscallNumber::DiskWrite) => self.disk_io(Op::Write, a0, a1, a2, a3),
            Some(SyscallNumber::DiskFlush) => self.disk_io(Op::Flush, a0, 0, 0, 0),
            other => match other {
                Some(SyscallNumber::Write) => self.write(a0, a1).map(one),
                Some(SyscallNumber::Spawn) => self.spawn_from_user([a0, a1, a2, a3, a4]).map(one),
                Some(SyscallNumber::GetPid) => Ok(one(self.current_proc().pid as u64)),
                Some(SyscallNumber::MapMem) => self.map_memory(a0, a1).map(one),
                Some(SyscallNumber::UnmapMem) => self.unmap_memory(a0, a1).map(|_| one(0)),
                Some(SyscallNumber::ThreadSpawn) => {
                    self.spawn_thread(a0, a1, a2, a3).map(|id| one(id as u64))
                }
                Some(SyscallNumber::FutexWake) => Ok(one(self.wake_futex(a0, a1))),
                Some(SyscallNumber::Kill) => {
                    let me = self.current_proc().pid;
                    let pid = u32::try_from(a0).map_err(|_| SysError::NotFound);
                    pid.and_then(|pid| self.kill(me, pid, a1 != 0)).map(|_| one(0))
                }
                Some(SyscallNumber::ProcList) => self.list(a0, a1).map(one),
                Some(SyscallNumber::DiskSize) => self.disk_size(a0).map(|s| [s / SECTORS_PER_BLOCK, s, 0]),
                Some(SyscallNumber::EndpointCreate) => self.create_endpoint().map(one),
                Some(SyscallNumber::ShmCreate) => self.create_shared(a0).map(one),
                Some(SyscallNumber::MapShmem) => self.map_shared(a0, a1 != 0),
                Some(SyscallNumber::UnmapShmem) => self.unmap_shared(a0).map(|_| one(0)),
                Some(SyscallNumber::WatchChildren) => self.watch_children(a0).map(|_| one(0)),
                Some(SyscallNumber::ScreenSize) => self.screen(a0).map(|_| {
                    let (width, height) = self.screen_size;
                    [width as u64, height as u64, 0]
                }),
                Some(SyscallNumber::ScreenFlush) => self.flush(a0, a1, a2).map(|_| one(0)),
                Some(SyscallNumber::InputListen) => self.screen(a0).and_then(|_| {
                    let to = self.own_endpoint(a1)?;
                    self.listen_to_input(to);
                    Ok(one(0))
                }),
                Some(SyscallNumber::Label) => self.label(a0, a1).map(one),
                Some(SyscallNumber::Random) => self.random(a0, a1).map(|_| one(0)),
                Some(SyscallNumber::NetSend) => self.send_frame(a0, a1, a2).map(|_| one(0)),
                Some(SyscallNumber::NetListen) => self.network(a0).and_then(|_| {
                    let to = self.own_endpoint(a1)?;
                    self.listen_to_network(to);
                    Ok(one(self.mac))
                }),
                Some(SyscallNumber::SoundPlay) => self.play_sound(a0, a1, a2).map(|_| one(0)),
                Some(SyscallNumber::Power) => self.power(a0, a1).map(|_| one(0)),
                Some(SyscallNumber::CapDerive) => self.derive(a0, a1).map(one),
                Some(SyscallNumber::CapClose) => self.close(a0).map(|_| one(0)),
                _ => Err(SysError::Invalid),
            }
            .map_err(Stop::Error),
        };
        let mut deadline = None;
        let object = match result {
            Ok(values) => {
                f.set_results(values);
                None
            }
            Err(Stop::Error(e)) => {
                f.set_status(e as u64);
                None
            }
            Err(Stop::RetryOn(object)) => Some(object),
            Err(Stop::RetryWithin(object, ns)) => {
                let now = timer::now_ns();
                let end = self.current_task().deadline.unwrap_or(now.saturating_add(ns));
                deadline = Some(end);
                if now < end && ns >= 1000 {
                    Some(object)
                } else {
                    f.set_status(SysError::TimedOut as u64);
                    deadline = None;
                    None
                }
            }
        };
        let p = self.current_task();
        p.deadline = deadline;
        if object.is_none() {
            self.dispatch();
            return f;
        }
        f.repeat_call();
        p.blocked_on = object.unwrap_or_default();
        let pid = p.pid;
        let state = match deadline {
            Some(wake_at_ns) => TaskState::Sleeping { wake_at_ns },
            None => TaskState::Blocked,
        };
        self.sched.set_state(pid, state);
        self.switch(f)
    }

    fn list(&mut self, ptr: u64, len: u64) -> Result<u64, SysError> {
        const SIZE: usize = core::mem::size_of::<ProcInfo>();
        let mut count = 0;
        for i in 0..self.procs.len() {
            let Some(p) = self.procs[i].as_ref().filter(|p| p.exit_status.is_none() && p.leader.is_none()) else {
                continue;
            };
            if (count + 1) * SIZE as u64 > len {
                break;
            }
            let active = (0..MAX_PROCS).filter(|s| self.belongs_to(*s, i)).any(|s| {
                let state = self.procs[s].as_ref().and_then(|t| self.sched.task_state(t.pid));
                matches!(state, Some(TaskState::Running | TaskState::Ready))
            });
            let mut info = ProcInfo {
                pid: p.pid,
                parent: p.parent,
                memory_kib: p.space.as_ref().map_or(0, |s| s.pages * PAGE_SIZE / 1024) as u32,
                active: active as u32,
                name: [0; NAME_LEN],
            };
            info.name[..p.name.len()].copy_from_slice(p.name.as_bytes());
            // Plain integers and bytes without padding.
            let bytes: [u8; SIZE] = unsafe { core::mem::transmute(info) };
            let at = ptr.checked_add(count * SIZE as u64).ok_or(SysError::Fault)?;
            let space = self.current_proc().space.as_ref();
            if !space.is_some_and(|s| s.copy_out(at, &bytes)) {
                return Err(SysError::Fault);
            }
            count += 1;
        }
        Ok(count)
    }

    fn power(&mut self, handle: u64, what: u64) -> Result<(), SysError> {
        let id = self.cap(handle, Rights::WRITE)?.object;
        if !self.objects.is_device(id, Device::Power) || what > 1 {
            return Err(SysError::Invalid);
        }
        for d in &mut self.disks {
            d.disk.prepare_power_off();
        }
        crate::arch::power(what == 1);
        Err(SysError::Unsupported)
    }

    fn screen(&mut self, handle: u64) -> Result<(), SysError> {
        let id = self.cap(handle, Rights::WRITE)?.object;
        let ok = self.objects.is_device(id, Device::Screen);
        ok.then_some(()).ok_or(SysError::Invalid)
    }

    fn flush(&mut self, handle: u64, at: u64, size: u64) -> Result<(), SysError> {
        self.screen(handle)?;
        let (width, height) = self.screen_size;
        let (x, y) = ((at >> 32) as u32, at as u32);
        let right = x.saturating_add((size >> 32) as u32).min(width);
        let bottom = y.saturating_add(size as u32).min(height);
        if x < right && y < bottom {
            self.note_changed((x, y, right, bottom));
        }
        Ok(())
    }

    /// An endpoint for messages from the kernel, as a capability to send to it. Only
    /// whoever receives there may ask for them; others could use them to mislead it.
    fn own_endpoint(&mut self, handle: u64) -> Result<Cap, SysError> {
        let cap = self.cap(handle, Rights::READ.union(Rights::WRITE))?;
        match self.objects.can_send(cap.object) {
            Err(IpcError::WrongKind) => Err(SysError::Invalid),
            _ => Ok(Cap {
                rights: Rights::WRITE,
                ..cap
            }),
        }
    }

    fn label(&mut self, handle: u64, label: u64) -> Result<u64, SysError> {
        let endpoint = self.cap(handle, Rights::READ)?.object;
        if !(1..=MAX_LABEL).contains(&label) {
            return Err(SysError::Invalid);
        }
        if self.current_proc().caps.is_full() {
            return Err(SysError::NoMemory);
        }
        let cap = self.objects.create_label(endpoint, label as u32).ok_or(SysError::Invalid)?;
        self.add_cap(cap)
    }

    fn random(&mut self, ptr: u64, len: u64) -> Result<(), SysError> {
        let mut bytes = [0; MAX_RANDOM];
        let bytes = bytes.get_mut(..len as usize).ok_or(SysError::Invalid)?;
        if !self.unlocked(|| random::fill(bytes)) {
            return Err(SysError::Unsupported);
        }
        let space = self.current_proc().space.as_ref();
        let copied = space.is_some_and(|s| s.copy_out(ptr, bytes));
        copied.then_some(()).ok_or(SysError::Fault)
    }

    fn network(&mut self, handle: u64) -> Result<(), SysError> {
        let id = self.cap(handle, Rights::WRITE)?.object;
        let ok = self.objects.is_device(id, Device::Network);
        ok.then_some(()).ok_or(SysError::Invalid)
    }

    fn send_frame(&mut self, handle: u64, ptr: u64, len: u64) -> Result<(), SysError> {
        self.network(handle)?;
        let mut frame = [0; MAX_FRAME];
        let frame = frame.get_mut(..len as usize).ok_or(SysError::Invalid)?;
        self.copy_in(ptr, frame)?;
        net::send(frame).then_some(()).ok_or(SysError::WouldBlock)
    }

    fn play_sound(&mut self, handle: u64, ptr: u64, len: u64) -> Result<(), SysError> {
        let id = self.cap(handle, Rights::WRITE)?.object;
        if !self.objects.is_device(id, Device::Sound) {
            return Err(SysError::Invalid);
        }
        let done = match len as usize {
            0 => sound::stop(),
            SOUND_PART => {
                let mut part = [0; SOUND_PART];
                self.copy_in(ptr, &mut part)?;
                sound::play(&part)
            }
            _ => return Err(SysError::Invalid),
        };
        done.then_some(()).ok_or(SysError::WouldBlock)
    }

    fn watch_children(&mut self, handle: u64) -> Result<(), SysError> {
        let to = self.own_endpoint(handle)?;
        if !self.objects.reserve(to.object, MAX_PROCS) {
            return Err(SysError::NoMemory);
        }
        self.objects.retain(to);
        if let Some(old) = self.current_proc().watcher.replace(to) {
            self.release(old);
        }
        Ok(())
    }

    fn unmap_shared(&mut self, start: u64) -> Result<(), SysError> {
        let p = self.current_proc();
        let at = p.mapped.iter().position(|m| m.start == start).ok_or(SysError::Invalid)?;
        let m = p.mapped.swap_remove(at);
        if let Some(space) = &mut p.space {
            space.unmap_shared(m.start, m.pages);
        }
        self.release(Cap {
            object: m.object,
            rights: Rights::NONE,
        });
        Ok(())
    }

    /// In sectors.
    fn disk_size(&mut self, handle: u64) -> Result<u64, SysError> {
        let id = self.cap(handle, Rights::NONE)?.object;
        self.windows.iter().find(|w| w.object == id).map(|w| w.sectors).ok_or(SysError::Invalid)
    }

    /// Runs once to start the request and again, after the interrupt, to collect it.
    fn disk_io(
        &mut self,
        op: Op,
        handle: u64,
        block: u64,
        ptr: u64,
        count: u64,
    ) -> Result<[u64; 3], Stop> {
        let needed = if op == Op::Read { Rights::READ } else { Rights::WRITE };
        let id = self.cap(handle, needed)?.object;
        let win = self.windows.iter().find(|w| w.object == id).ok_or(SysError::Invalid)?;
        let (number, first, sectors) = (win.disk, win.first, win.sectors);
        let (me, program) = (self.current_task().pid, self.current_proc().pid);
        if self.collect_abandoned_request(number) {
            self.wake_next_disk_waiter(number);
        }
        let (abs_sector, len) = if op == Op::Flush {
            (0, 0)
        } else {
            let end = block.checked_add(count).ok_or(SysError::Invalid)?;
            if count == 0 || count > MAX_DISK_RUN as u64 || end > sectors.div_ceil(SECTORS_PER_BLOCK) {
                return Err(SysError::Invalid.into());
            }
            let start = block.checked_mul(SECTORS_PER_BLOCK).ok_or(SysError::Invalid)?;
            let abs = first.checked_add(start).ok_or(SysError::Invalid)?;
            // The last block of a drive or partition may be shorter than DISK_BLOCK.
            let left = sectors
                .checked_sub(start)
                .and_then(|s| s.checked_mul(SECTOR_SIZE as u64))
                .ok_or(SysError::Invalid)?;
            let bytes = (count as usize).checked_mul(DISK_BLOCK).ok_or(SysError::Invalid)?;
            let len = bytes.min(usize::try_from(left).unwrap_or(usize::MAX));
            let sec_count = (len / SECTOR_SIZE) as u64;
            let sec_end = abs.checked_add(sec_count).ok_or(SysError::Invalid)?;
            let win_end = first.checked_add(sectors).ok_or(SysError::Invalid)?;
            if sec_count == 0 || sec_end > win_end || sec_end > self.disks[number].disk.sectors {
                return Err(SysError::Invalid.into());
            }
            (abs, len)
        };
        let slot = self.slot_of(program).expect("current program");
        let space = self.procs[slot].as_ref().and_then(|p| p.space.as_ref());
        let Some(space) = space else { return Err(SysError::Unsupported.into()) };
        let SharedDisk { disk, wait_id, owner, owner_window, waiters } = &mut self.disks[number];
        let wait_id = *wait_id;

        if *owner == Some(me) {
            if *owner_window != id {
                return Err(SysError::Invalid.into());
            }
            let Some(ok) = disk.finished() else {
                return Err(Stop::RetryOn([Some(wait_id), None]));
            };
            let copied = op != Op::Read || !ok || space.copy_out(ptr, &disk.buffer[..len]);
            *owner = None;
            *owner_window = 0;
            self.wake_next_disk_waiter(number);
            return match (ok, copied) {
                (false, _) => Err(SysError::Io.into()),
                (_, false) => Err(SysError::Fault.into()),
                _ => Ok([0; 3]),
            };
        }
        if owner.is_some() || (!waiters.is_empty() && waiters.front() != Some(&me)) {
            if !waiters.contains(&me) {
                if waiters.len() >= waiters.capacity() {
                    return Err(SysError::NoMemory.into());
                }
                waiters.push_back(me);
            }
            return Err(Stop::RetryOn([Some(wait_id), None]));
        }
        let accessible = match op {
            Op::Read => space.is_writable(ptr, len),
            Op::Write => space.copy_in(ptr, &mut disk.buffer[..len]),
            Op::Flush => true,
        };
        if waiters.front() == Some(&me) {
            waiters.pop_front();
        }
        if !accessible {
            self.wake_next_disk_waiter(number);
            return Err(SysError::Fault.into());
        }
        disk.start(op, abs_sector, len);
        *owner = Some(me);
        *owner_window = id;
        if disk.is_memory() {
            return self.disk_io(op, handle, block, ptr, count); // It is done already.
        }
        Err(Stop::RetryOn([Some(wait_id), None]))
    }

    /// Frees the disk if it finished the request of a program that has ended.
    pub fn collect_abandoned_request(&mut self, number: usize) -> bool {
        let d = &mut self.disks[number];
        if d.owner == Some(NOBODY) && d.disk.finished().is_some() {
            d.owner = None;
            d.owner_window = 0;
            return true;
        }
        false
    }

    fn copy_in(&mut self, ptr: u64, out: &mut [u8]) -> Result<(), SysError> {
        match &self.current_proc().space {
            Some(space) if space.copy_in(ptr, out) => Ok(()),
            _ => Err(SysError::Fault),
        }
    }

    fn write(&mut self, ptr: u64, len: u64) -> Result<u64, SysError> {
        // Short writes are allowed; this bounds time spent in the kernel.
        let mut buf = [0u8; 256];
        let n = len.min(buf.len() as u64) as usize;
        self.copy_in(ptr, &mut buf[..n])?;
        self.unlocked(|| {
            let _lock = serial::exclusive();
            let mut serial = Serial;
            for &b in &buf[..n] {
                if b == b'\n' {
                    serial.write_byte(b'\r');
                }
                serial.write_byte(b);
                crate::arch::while_working();
            }
        });
        Ok(n as u64)
    }

    /// `Err(RetryOn)` while the number at `address` is the expected one.
    fn wait_for_change(&mut self, address: u64, expected: u64) -> Result<[u64; 3], Stop> {
        let mut value = [0; 4];
        if address % 4 != 0 {
            return Err(SysError::Invalid.into());
        }
        self.copy_in(address, &mut value)?;
        if u32::from_le_bytes(value) as u64 != expected {
            return Ok([0; 3]);
        }
        self.current_task().futex = Some(address);
        Err(Stop::RetryOn([None; 2]))
    }

    fn spawn_from_user(&mut self, [ptr, len, arg, first, second]: [u64; 5]) -> Result<u64, SysError> {
        let mut buf = [0u8; NAME_LEN];
        let name = buf
            .get_mut(..usize::try_from(len).map_err(|_| SysError::Invalid)?)
            .ok_or(SysError::NotFound)?;
        self.copy_in(ptr, name)?;
        let name = core::str::from_utf8(name).map_err(|_| SysError::NotFound)?;
        self.grants([first, second])?;
        let loaded = self.unlocked(|| Loaded::new(name))?;
        // Another thread may have closed them meanwhile. And whoever ends a program with all
        // that it started must not miss this one.
        let grants = match self.grants([first, second]) {
            Ok(grants) if !self.is_ending() => grants,
            other => {
                self.unlocked(|| loaded.forget());
                return Err(other.err().unwrap_or(SysError::Denied));
            }
        };
        let parent = self.current_proc().pid;
        self.spawn(loaded, arg, parent, grants).map(u64::from)
    }

    fn grants(&mut self, handles: [u64; 2]) -> Result<[Option<Cap>; 2], SysError> {
        let mut grants = [None; 2];
        for (grant, handle) in grants.iter_mut().zip(handles) {
            if handle != 0 {
                *grant = Some(self.cap(handle, Rights::NONE)?);
            }
        }
        Ok(grants)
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
        // The status goes to one thread.
        if self.procs.iter().flatten().any(|p| p.waiting_for == Some(pid as u32)) {
            return Err(SysError::NotFound);
        }
        let task = self.current_task();
        task.waiting_for = Some(pid as u32);
        let id = task.pid;
        self.sched.set_state(id, TaskState::Blocked);
        Ok(None)
    }

    /// `at`: 0, or where memory was given back.
    fn map_memory(&mut self, bytes: u64, at: u64) -> Result<u64, SysError> {
        let page = PAGE_SIZE as u64;
        if bytes == 0 {
            return Err(SysError::Invalid);
        }
        let count = bytes.div_ceil(page);
        if count > (layout::HEAP_END - layout::HEAP_BASE) / page {
            return Err(SysError::NoMemory);
        }
        let has = self.current_proc().space.as_ref().ok_or(SysError::Unsupported)?.pages;
        let large = has as u64 + count > LARGE_PROGRAM as u64;
        let kept = if large { proc::memory().1 / 8 / PAGE_SIZE } else { 0 };
        let kept = kept.max(KERNEL_RESERVE);
        let needed = (count + count / 512 + 4) as usize; // With tables.
        if needed + kept > FRAMES.lock().free_frames() {
            return Err(SysError::NoMemory);
        }
        if bytes > MAX_MAP {
            return Err(SysError::Invalid);
        }
        let mut pages = self.unlocked(|| EmptyPages::take(needed, kept)).ok_or(SysError::NoMemory)?;

        // Everything about addresses is checked only now: other threads may map memory, too.
        let p = self.current_proc();
        let space = p.space.as_mut().ok_or(SysError::Unsupported)?;
        let start = if at == 0 { p.heap_next } else { at };
        let end = start.checked_add(count * page).ok_or(SysError::Invalid)?;
        if at == 0 {
            if end > layout::HEAP_END {
                return Err(SysError::NoMemory);
            }
        } else {
            let given_back = at % page == 0 && at >= layout::HEAP_BASE && end <= p.heap_next;
            if !given_back || !space.is_unmapped(at, count as usize) {
                return Err(SysError::Invalid);
            }
        }
        for i in 0..count {
            // Cannot fail: the addresses are free, and there are enough pages.
            let mapped = space.map_new(&mut pages, start + i * page, Access::ReadWrite);
            assert!(mapped.is_some(), "new memory");
        }
        p.heap_next = p.heap_next.max(end);
        Ok(start)
    }

    fn unmap_memory(&mut self, start: u64, bytes: u64) -> Result<(), SysError> {
        let page = PAGE_SIZE as u64;
        let p = self.current_proc();
        let end = start.checked_add(bytes).ok_or(SysError::Invalid)?;
        let whole = start % page == 0 && bytes % page == 0 && (1..=MAX_MAP).contains(&bytes);
        if !whole || start < layout::HEAP_BASE || end > p.heap_next {
            return Err(SysError::Invalid);
        }
        let space = p.space.as_mut().ok_or(SysError::Unsupported)?;
        let done = space.unmap_private(start, (bytes / page) as usize);
        done.then_some(()).ok_or(SysError::Invalid)
    }

    fn add_cap(&mut self, cap: Cap) -> Result<u64, SysError> {
        self.current_proc()
            .caps
            .insert(cap.object as u64, cap.rights)
            .map(|h| h.0)
            .ok_or(SysError::NoMemory)
    }

    fn create_endpoint(&mut self) -> Result<u64, SysError> {
        if self.current_proc().caps.is_full() {
            return Err(SysError::NoMemory);
        }
        let cap = self.objects.create_endpoint().ok_or(SysError::NoMemory)?;
        self.add_cap(cap)
    }

    fn create_shared(&mut self, bytes: u64) -> Result<u64, SysError> {
        if bytes == 0 || bytes > MAX_SHARED {
            return Err(SysError::Invalid);
        }
        if self.current_proc().caps.is_full() {
            return Err(SysError::NoMemory);
        }
        let count = bytes.div_ceil(PAGE_SIZE as u64) as usize;
        let pages = self.unlocked(|| {
            let mut pages = Vec::new();
            pages.try_reserve_exact(count).ok()?;
            let mut new = EmptyPages::take(count, KERNEL_RESERVE)?;
            pages.extend(core::iter::from_fn(|| new.next()));
            Some(pages)
        });
        let give_back = |pages: Vec<usize>| {
            let mut frames = FRAMES.lock();
            for page in pages {
                frames.free(page);
            }
            Err(SysError::NoMemory)
        };
        let pages = pages.ok_or(SysError::NoMemory)?;
        // Another thread may have used the last place meanwhile.
        if self.current_proc().caps.is_full() {
            return give_back(pages);
        }
        match self.objects.create_shared(pages) {
            Ok(cap) => self.add_cap(cap),
            Err(pages) => give_back(pages),
        }
    }

    fn map_shared(&mut self, handle: u64, writable: bool) -> Result<[u64; 3], SysError> {
        let (needed, access) = if writable {
            (Rights::READ.union(Rights::WRITE), Access::ReadWrite)
        } else {
            (Rights::READ, Access::ReadOnly)
        };
        let cap = self.cap(handle, needed)?;
        let count = self
            .objects
            .shared_pages(cap.object)
            .ok_or(SysError::Invalid)?
            .len();
        let bytes = (count * PAGE_SIZE) as u64;
        let mut tables = EmptyPages::take(count / 512 + 4, KERNEL_RESERVE).ok_or(SysError::NoMemory)?;
        let p = self.current_proc();
        if p.mapped.len() >= MAX_MAPPINGS {
            return Err(SysError::NoMemory);
        }
        p.mapped.try_reserve(1).map_err(|_| SysError::NoMemory)?;
        let end = |m: &Mapping| m.start + (m.pages * PAGE_SIZE) as u64;
        let mut start = layout::HEAP_END;
        while let Some(m) = p.mapped.iter().find(|m| m.start < start + bytes && start < end(m)) {
            start = end(m);
        }
        if start + bytes > layout::SHARED_END {
            return Err(SysError::NoMemory);
        }

        for i in 0..count {
            let page = self.objects.shared_pages(cap.object).expect("checked")[i];
            let va = start + (i * PAGE_SIZE) as u64;
            let space = self.current_proc().space.as_mut();
            // Cannot fail: the address is free, and there are enough tables.
            let mapped = space.is_some_and(|s| s.map_shared(&mut tables, va, page, access));
            assert!(mapped, "shared mapping");
        }
        self.objects.retain(Cap {
            object: cap.object,
            rights: Rights::NONE,
        });
        self.current_proc().mapped.push(Mapping {
            object: cap.object,
            start,
            pages: count,
        });
        Ok([start, bytes, 0])
    }

    fn derive(&mut self, handle: u64, mask: u64) -> Result<u64, SysError> {
        let cap = self.cap(handle, Rights::NONE)?;
        let cap = Cap {
            rights: cap.rights.attenuate(Rights(mask as u32)),
            ..cap
        };
        let new = self.add_cap(cap)?;
        self.objects.retain(cap);
        Ok(new)
    }

    fn close(&mut self, handle: u64) -> Result<(), SysError> {
        let cap = self.cap(handle, Rights::NONE)?;
        self.current_proc().caps.revoke(CapabilityHandle(handle));
        self.release(cap);
        Ok(())
    }

    fn send(&mut self, handle: u64, ptr: u64, len: u64, attach: u64) -> Result<(), Stop> {
        let through = self.cap(handle, Rights::WRITE)?.object;
        let (to, label) = self.objects.destination(through);
        if len > MAX_MESSAGE as u64 {
            return Err(SysError::Invalid.into());
        }
        let cap = match attach {
            0 => None,
            handle => Some(self.cap(handle, Rights::NONE)?),
        };
        if cap.is_some_and(|c| !self.objects.may_travel(c)) {
            return Err(SysError::Denied.into());
        }
        self.objects.can_send(to).map_err(|e| blocked(e, to))?;

        let mut data = Vec::new();
        if FRAMES.lock().free_frames() < MESSAGE_RESERVE
            || data.try_reserve_exact(len as usize).is_err()
        {
            return Err(SysError::NoMemory.into());
        }
        data.resize(len as usize, 0);
        self.copy_in(ptr, &mut data)?;
        if let Some(cap) = cap {
            self.objects.retain(cap);
        }
        let sender = self.current_proc().pid;
        self.objects.send(
            to,
            Message {
                sender,
                label,
                data,
                cap,
            },
        );
        self.wake_blocked(Some(to));
        self.note_sent(to);
        Ok(())
    }

    /// Takes the next message from the first of `handles` that has one.
    fn receive(&mut self, handles: &[u64], ptr: u64, len: u64) -> Result<[u64; 3], Stop> {
        let mut endpoints = [None; 2];
        for (e, handle) in endpoints.iter_mut().zip(handles) {
            *e = Some(self.cap(*handle, Rights::READ)?.object);
        }
        let len = len.min(MAX_MESSAGE as u64) as usize;
        let space = self.current_proc().space.as_ref();
        if !space.is_some_and(|s| s.is_writable(ptr, len)) {
            return Err(SysError::Fault.into());
        }
        let mut stop = Stop::Error(SysError::Closed);
        for (index, from) in endpoints.iter().flatten().copied().enumerate() {
            // On these errors the message stays queued.
            let (size, has_cap) = match self.objects.peek(from) {
                Ok(next) => next,
                Err(IpcError::Closed) => continue,
                Err(IpcError::WouldBlock) => {
                    stop = Stop::RetryOn(endpoints);
                    continue;
                }
                Err(IpcError::WrongKind) => return Err(SysError::Invalid.into()),
            };
            if size > len {
                return Err(SysError::Invalid.into());
            }
            if has_cap && self.current_proc().caps.is_full() {
                return Err(SysError::NoMemory.into());
            }
            let message = self.objects.receive(from).expect("peeked");
            // The queued reference moves into this process's table.
            let cap = match message.cap {
                Some(cap) => self.add_cap(cap)?,
                None => 0,
            };
            if let Some(space) = &self.current_proc().space {
                space.copy_out(ptr, &message.data);
            }
            self.wake_blocked(Some(from));
            let sender = message.sender as u64 | (index as u64) << 32 | (message.label as u64) << 33;
            return Ok([size as u64, cap, sender]);
        }
        Err(stop)
    }
}
