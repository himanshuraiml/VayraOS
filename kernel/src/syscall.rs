//! System calls. Every argument comes from an untrusted program.

use alloc::vec::Vec;

use new_os_abi::syscall::{layout, SysError, SyscallNumber, MAX_MAP, MAX_MESSAGE};
use new_os_abi::{CapabilityHandle, Rights};
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::objects::{Cap, IpcError, Message};
use new_os_hal::scheduler::TaskState;
use new_os_hal::SerialPort;

use crate::interrupts::TrapFrame;
use crate::kalloc::FRAMES;
use crate::mmu::{alloc_zeroed, Access};
use crate::proc::{cpu_count, Kernel};
use crate::serial::{self, Pl011Serial};
use crate::timer;

const NAME_LEN: usize = 16;
/// Frames programs cannot take, so the kernel itself never runs dry.
const KERNEL_RESERVE: usize = 256;

/// Why a call did not produce a result right away.
enum Stop {
    Error(SysError),
    /// Block until something changes on this endpoint, then run the call again.
    RetryOn(u32),
}

impl From<SysError> for Stop {
    fn from(e: SysError) -> Self {
        Self::Error(e)
    }
}

fn blocked(e: IpcError, endpoint: u32) -> Stop {
    match e {
        IpcError::WouldBlock => Stop::RetryOn(endpoint),
        IpcError::Closed => Stop::Error(SysError::Closed),
        IpcError::WrongKind => Stop::Error(SysError::Invalid),
    }
}

impl Kernel {
    pub fn handle_syscall(&mut self, f: &mut TrapFrame) -> *mut TrapFrame {
        let [a0, a1, a2, a3] = [f.x[0], f.x[1], f.x[2], f.x[3]];
        let one = |v: u64| [v, 0, 0];
        let result: Result<[u64; 3], Stop> = match SyscallNumber::from_raw(f.x[8]) {
            Some(SyscallNumber::Exit) => {
                self.terminate_current(a0 & 0xFFFF_FFFF);
                return self.switch(f);
            }
            Some(SyscallNumber::Yield) => {
                f.x[0] = 0;
                return self.switch(f);
            }
            Some(SyscallNumber::SleepNs) => {
                f.x[0] = 0;
                let wake_at_ns = timer::now_ns().saturating_add(a0);
                let pid = self.current_proc().pid;
                self.sched.set_state(pid, TaskState::Sleeping { wake_at_ns });
                return self.switch(f);
            }
            Some(SyscallNumber::Wait) => match self.wait(a0) {
                Ok(Some(status)) => Ok(one(status)),
                Ok(None) => return self.switch(f), // `x0` is filled in when the child exits
                Err(e) => Err(e.into()),
            },
            Some(SyscallNumber::SendIpc) => self.send(a0, a1, a2, a3).map(|_| one(0)),
            Some(SyscallNumber::RecvIpc) => self.receive(a0, a1, a2),
            other => match other {
                Some(SyscallNumber::Write) => self.write(a0, a1).map(one),
                Some(SyscallNumber::Spawn) => self.spawn_from_user(a0, a1, a2, a3).map(one),
                Some(SyscallNumber::GetPid) => Ok(one(self.current_proc().pid as u64)),
                Some(SyscallNumber::MapMem) => self.map_memory(a0).map(one),
                Some(SyscallNumber::TimeNs) => Ok(one(timer::now_ns())),
                Some(SyscallNumber::MemFree) => {
                    Ok(one((FRAMES.lock().free_frames() * PAGE_SIZE) as u64))
                }
                Some(SyscallNumber::CpuCount) => Ok(one(cpu_count() as u64)),
                Some(SyscallNumber::EndpointCreate) => self.create_endpoint().map(one),
                Some(SyscallNumber::ShmCreate) => self.create_shared(a0).map(one),
                Some(SyscallNumber::MapShmem) => self.map_shared(a0, a1 != 0),
                Some(SyscallNumber::CapDerive) => self.derive(a0, a1).map(one),
                Some(SyscallNumber::CapClose) => self.close(a0).map(|_| one(0)),
                _ => Err(SysError::Invalid),
            }
            .map_err(Stop::Error),
        };
        match result {
            Ok(values) => f.x[..3].copy_from_slice(&values),
            Err(Stop::Error(e)) => f.x[0] = e as u64,
            Err(Stop::RetryOn(endpoint)) => {
                f.elr -= 4; // Back to the `svc` instruction, arguments untouched.
                let p = self.current_proc();
                p.blocked_on = Some(endpoint);
                let pid = p.pid;
                self.sched.set_state(pid, TaskState::Blocked);
                return self.switch(f);
            }
        }
        self.dispatch();
        f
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
        let _lock = serial::exclusive();
        let mut serial = Pl011Serial::attach();
        for &b in &buf[..n] {
            if b == b'\n' {
                serial.write_byte(b'\r');
            }
            serial.write_byte(b);
        }
        Ok(n as u64)
    }

    fn spawn_from_user(
        &mut self,
        ptr: u64,
        len: u64,
        arg: u64,
        grant: u64,
    ) -> Result<u64, SysError> {
        let mut buf = [0u8; NAME_LEN];
        let name = buf
            .get_mut(..usize::try_from(len).map_err(|_| SysError::Invalid)?)
            .ok_or(SysError::NotFound)?;
        self.copy_in(ptr, name)?;
        let name = core::str::from_utf8(name).map_err(|_| SysError::NotFound)?;
        let grant = match grant {
            0 => None,
            handle => Some(self.cap(handle, Rights::NONE)?),
        };
        let parent = self.current_proc().pid;
        self.spawn(name, arg, parent, grant).map(u64::from)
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

    /// Reserves address space for `bytes` and checks that `extra + page tables` frames
    /// are available. Nothing is changed yet.
    fn plan_mapping(&mut self, bytes: u64, extra: u64) -> Result<(u64, u64), SysError> {
        let page = PAGE_SIZE as u64;
        let start = self.current_proc().heap_next;
        let pages = bytes.div_ceil(page);
        let tables = pages / 512 + 3;
        let free = FRAMES.lock().free_frames().saturating_sub(KERNEL_RESERVE) as u64;
        if pages > (layout::HEAP_END - start) / page || extra + tables > free {
            return Err(SysError::NoMemory);
        }
        Ok((start, pages))
    }

    fn map_memory(&mut self, bytes: u64) -> Result<u64, SysError> {
        let page = PAGE_SIZE as u64;
        if bytes == 0 {
            return Err(SysError::Invalid);
        }
        let (start, pages) = self.plan_mapping(bytes, bytes.div_ceil(page))?;
        if bytes > MAX_MAP {
            return Err(SysError::Invalid);
        }
        let p = self.current_proc();
        let space = p.space.as_mut().ok_or(SysError::Unsupported)?;
        let mut frames = FRAMES.lock();
        for i in 0..pages {
            // Cannot run out: the frames were counted above, under the kernel lock.
            // Only the kernel heap can compete, and it is covered by the reserve.
            space
                .map_new(&mut frames, start + i * page, Access::ReadWrite)
                .ok_or(SysError::NoMemory)?;
        }
        p.heap_next = start + pages * page;
        Ok(start)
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
        if bytes == 0 || bytes > MAX_MAP {
            return Err(SysError::Invalid);
        }
        if self.current_proc().caps.is_full() {
            return Err(SysError::NoMemory);
        }
        let count = bytes.div_ceil(PAGE_SIZE as u64) as usize;
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(count)
            .map_err(|_| SysError::NoMemory)?;
        {
            let mut frames = FRAMES.lock();
            if frames.free_frames() < count + KERNEL_RESERVE {
                return Err(SysError::NoMemory);
            }
            for _ in 0..count {
                pages.push(alloc_zeroed(&mut frames).expect("frames were counted"));
            }
        }
        match self.objects.create_shared(pages) {
            Ok(cap) => self.add_cap(cap),
            Err(pages) => {
                let mut frames = FRAMES.lock();
                for page in pages {
                    frames.free(page);
                }
                Err(SysError::NoMemory)
            }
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
        let (start, _) = self.plan_mapping(bytes, 0)?;
        self.current_proc()
            .mapped
            .try_reserve(1)
            .map_err(|_| SysError::NoMemory)?;

        let mut frames = FRAMES.lock();
        for i in 0..count {
            let page = self.objects.shared_pages(cap.object).expect("checked")[i];
            let va = start + (i * PAGE_SIZE) as u64;
            let space = self.current_proc().space.as_mut();
            if !space.is_some_and(|s| s.map_shared(&mut frames, va, page, access)) {
                // Unreachable after `plan_mapping`; keep the object alive regardless.
                debug_assert!(false);
                break;
            }
        }
        drop(frames);
        self.objects.retain(Cap {
            object: cap.object,
            rights: Rights::NONE,
        });
        let p = self.current_proc();
        p.mapped.push(cap.object);
        p.heap_next = start + bytes;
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
        let to = self.cap(handle, Rights::WRITE)?.object;
        if len > MAX_MESSAGE as u64 {
            return Err(SysError::Invalid.into());
        }
        let mut message = Message {
            sender: self.current_proc().pid,
            len: len as usize,
            data: [0; MAX_MESSAGE],
            cap: None,
        };
        self.copy_in(ptr, &mut message.data[..len as usize])?;
        if attach != 0 {
            let cap = self.cap(attach, Rights::NONE)?;
            if !self.objects.may_travel(cap) {
                return Err(SysError::Denied.into());
            }
            message.cap = Some(cap);
        }
        self.objects.can_send(to).map_err(|e| blocked(e, to))?;
        if let Some(cap) = message.cap {
            self.objects.retain(cap);
        }
        self.objects.send(to, message);
        self.wake_blocked(Some(to));
        Ok(())
    }

    fn receive(&mut self, handle: u64, ptr: u64, len: u64) -> Result<[u64; 3], Stop> {
        let from = self.cap(handle, Rights::READ)?.object;
        let len = len.min(MAX_MESSAGE as u64) as usize;
        let space = self.current_proc().space.as_ref();
        if !space.is_some_and(|s| s.is_writable(ptr, len)) {
            return Err(SysError::Fault.into());
        }
        // On these errors the message stays queued.
        let (size, has_cap) = self.objects.peek(from).map_err(|e| blocked(e, from))?;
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
            space.copy_out(ptr, &message.data[..size]);
        }
        self.wake_blocked(Some(from));
        Ok([size as u64, cap, message.sender as u64])
    }
}
