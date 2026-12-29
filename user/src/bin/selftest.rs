//! Boot-time proof of the kernel's guarantees. `scripts/boot_test.py` runs it.
//!
//! The same program plays every role; `arg` selects one.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};
use vayra_user::sync::{Condvar, Mutex};
use vayra_user::*;

entry!(main);

const SPIN: u64 = 1;
const EXIT_7: u64 = 2;
const SLEEPER: u64 = 3;
const HOG: u64 = 4;
const ORPHANER: u64 = 5;
const ECHO: u64 = 6;
const SLOW_READER: u64 = 7;
const SHARED_WRITER: u64 = 8;
const SHARED_READER: u64 = 9;
const PING: u64 = 10;
const STRESS: u64 = 11;
const BIG: u64 = 12;
const DISK_USER: u64 = 13;
const BLOCKED: u64 = 14;
const BUSY: u64 = 15;
const LATE_SENDER: u64 = 16;
const DISK_HAMMER: u64 = 17;
const PARENT: u64 = 18;
const USE_UNMAPPED: u64 = 19;
const LINGERER: u64 = 20;
const TWO_ENDS: u64 = 21;
const THREAD_CRASH: u64 = 22;
const THREADS_LEFT: u64 = 23;
const USE_RETURNED: u64 = 24;
const LARGE: u64 = 25;
const CHURN: u64 = 26;
const REGROW: u64 = 27;
const HEAVY: u64 = 28;
const FAULT: u64 = 100;
const GROUP: u64 = 200;
const ISOLATE: u64 = 1000;

const DATA_ABORT: u64 = 0x24;
const CODE_ABORT: u64 = 0x20;
const UNDEFINED: u64 = 0x00;

const KERNEL_CODE: u64 = 0x4020_0000;
const KERNEL_DATA: u64 = 0x4040_0000;
const UART: u64 = 0x0900_0000;

const FAULTS: [(&str, u64); 10] = [
    ("write kernel data", DATA_ABORT),
    ("read kernel data", DATA_ABORT),
    ("read kernel code", DATA_ABORT),
    ("jump into kernel", CODE_ABORT),
    ("read null", DATA_ABORT),
    ("read device registers", DATA_ABORT),
    ("write own code", DATA_ABORT),
    ("run code from stack", CODE_ABORT),
    ("overflow stack", DATA_ABORT),
    ("read system register", UNDEFINED),
];

fn main(arg: u64) -> u32 {
    match arg {
        0 => run_all(),
        SPIN => spin(),
        EXIT_7 => 7,
        SLEEPER => {
            sleep_ms(150);
            0
        }
        HOG => {
            let mut got = 0;
            while map_mem(1 << 20).is_ok() {
                got += 1;
            }
            (got == 0) as u32
        }
        ORPHANER => {
            let _ = spawn("selftest", EXIT_7);
            let _ = spawn("selftest", SLEEPER);
            sleep_ms(30);
            0
        }
        ECHO => echo().is_err() as u32,
        SLOW_READER => slow_reader(),
        SHARED_WRITER => shared_writer().is_err() as u32,
        SHARED_READER => shared_reader(),
        PING => ping(1),
        STRESS => stress().is_err() as u32,
        BIG => big().is_err() as u32,
        CHURN => churn_until_ended(),
        // Clearing it away takes a while.
        HEAVY => {
            let _memory = map_mem(8 << 20);
            sleep_ms(10_000);
            0
        }
        REGROW => regrow(),
        LARGE => (large() != Ok(true)) as u32,
        DISK_USER => disk_user().is_err() as u32,
        BLOCKED => endpoint().and_then(|e| e.receive(&mut [])).is_err() as u32,
        LATE_SENDER => {
            sleep_ms(30);
            startup_cap().map_or(1, |c| c.send(b"late").is_err() as u32)
        }
        PARENT => parent().is_err() as u32,
        USE_UNMAPPED => use_unmapped().is_err() as u32,
        LINGERER => {
            sleep_ms(30);
            let sent = startup_cap().map_or(1, |c| c.send(b"late").is_err() as u32);
            sleep_ms(10_000);
            sent
        }
        DISK_HAMMER => disk_hammer().is_err() as u32,
        TWO_ENDS => two_ends().is_err() as u32,
        THREAD_CRASH => {
            let crash = thread::spawn(|| unsafe { (0 as *mut u32).write_volatile(black_box(1)) });
            let _ = crash.map(|t| t.join());
            0
        }
        THREADS_LEFT => {
            for _ in 0..3 {
                core::mem::forget(thread::spawn(|| spin()));
            }
            sleep_ms(20);
            5
        }
        USE_RETURNED => {
            let Ok(memory) = map_mem(1 << 20) else { return 1 };
            let at = memory.as_mut_ptr();
            unsafe {
                at.write_volatile(7);
                unmap_mem(at, 1 << 20);
                at.read_volatile() as u32
            }
        }
        BUSY => loop {
            core::hint::spin_loop();
        },
        n if n >= ISOLATE => isolate(n),
        n if n >= GROUP => (GROUPS[(n - GROUP) as usize].1() != Ok(true)) as u32,
        n => do_fault(n - FAULT),
    }
}

type Group = fn() -> Result<bool, SysError>;

/// Each runs in its own process, so whatever it leaves behind must be cleaned up.
const GROUPS: [(&str, Group); 18] = [
    ("receive with a time limit; send without waiting", time_limits),
    ("a parent can end its children, nobody else", killing),
    ("messages and replies between programs", || echo_rounds(200)),
    ("sender waits for a slow reader; order kept", backpressure),
    ("shared memory; read-only copy cannot write", sharing),
    ("capability rules", cap_rules),
    ("child of a busy parent gets CPU time", child_of_busy_parent),
    ("shared memory can be taken out again", unmapping),
    ("listening to two endpoints", two_endpoints),
    ("the end of children is announced", watching),
    ("only the desktop may use the screen", screen_rules),
    ("memory is returned while a program runs", returning),
    ("threads share memory, wait for each other and end", threads),
    ("threads end with their program", threads_end),
    ("threads change memory at once, and are ended meanwhile", ended_in_the_middle),
    ("nothing escapes when a program is ended with all it started", none_escapes),
    ("a program can both send and receive from its start", pipe_through),
    // Last, because it is left out on a single CPU.
    ("programs run on several CPUs at once", parallel),
];

fn read(addr: u64) {
    black_box(unsafe { (addr as *const u32).read_volatile() });
}

fn do_fault(which: u64) -> u32 {
    let jump = |addr: u64| unsafe { core::mem::transmute::<u64, extern "C" fn()>(addr)() };
    match which {
        0 => unsafe { (KERNEL_DATA as *mut u64).write_volatile(1) },
        1 => read(KERNEL_DATA),
        2 => read(KERNEL_CODE),
        3 => jump(KERNEL_CODE),
        4 => read(0),
        5 => read(UART),
        6 => unsafe { (main as *const () as *mut u32).write_volatile(0) },
        7 => jump(layout::STACK_TOP - 64),
        8 => {
            recurse(0);
        }
        #[cfg(target_arch = "aarch64")]
        _ => unsafe { core::arch::asm!("mrs {}, sctlr_el1", out(reg) _) },
        #[cfg(target_arch = "x86_64")]
        _ => unsafe { core::arch::asm!("mov {}, cr0", out(reg) _) },
    }
    0
}

#[inline(never)]
#[allow(unconditional_recursion)]
fn recurse(n: u64) -> u64 {
    let pad = black_box([n; 32]);
    recurse(n + 1) + pad[(n % 32) as usize]
}

/// Burns CPU without ever yielding, checking that all FP/SIMD registers
/// survive preemption. Each process uses its own values.
fn spin() -> u32 {
    let mut values = [0u128; 32];
    for (i, v) in values.iter_mut().enumerate() {
        *v = u128::from_ne_bytes([(pid() as u8).wrapping_mul(37).wrapping_add(i as u8); 16]);
    }
    let end = time_ms() + 400;
    while time_ms() < end {
        let mut after = [0u128; 32];
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!(
                "ld1 {{v0.2d, v1.2d, v2.2d, v3.2d}}, [{i}], #64",
                "ld1 {{v4.2d, v5.2d, v6.2d, v7.2d}}, [{i}], #64",
                "ld1 {{v8.2d, v9.2d, v10.2d, v11.2d}}, [{i}], #64",
                "ld1 {{v12.2d, v13.2d, v14.2d, v15.2d}}, [{i}], #64",
                "ld1 {{v16.2d, v17.2d, v18.2d, v19.2d}}, [{i}], #64",
                "ld1 {{v20.2d, v21.2d, v22.2d, v23.2d}}, [{i}], #64",
                "ld1 {{v24.2d, v25.2d, v26.2d, v27.2d}}, [{i}], #64",
                "ld1 {{v28.2d, v29.2d, v30.2d, v31.2d}}, [{i}], #64",
                "2: subs {n}, {n}, #1",
                "b.ne 2b",
                "st1 {{v0.2d, v1.2d, v2.2d, v3.2d}}, [{o}], #64",
                "st1 {{v4.2d, v5.2d, v6.2d, v7.2d}}, [{o}], #64",
                "st1 {{v8.2d, v9.2d, v10.2d, v11.2d}}, [{o}], #64",
                "st1 {{v12.2d, v13.2d, v14.2d, v15.2d}}, [{o}], #64",
                "st1 {{v16.2d, v17.2d, v18.2d, v19.2d}}, [{o}], #64",
                "st1 {{v20.2d, v21.2d, v22.2d, v23.2d}}, [{o}], #64",
                "st1 {{v24.2d, v25.2d, v26.2d, v27.2d}}, [{o}], #64",
                "st1 {{v28.2d, v29.2d, v30.2d, v31.2d}}, [{o}], #64",
                i = inout(reg) values.as_ptr() => _,
                o = inout(reg) after.as_mut_ptr() => _,
                n = inout(reg) 10_000_000u64 => _,
                out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                out("v4") _, out("v5") _, out("v6") _, out("v7") _,
                out("v8") _, out("v9") _, out("v10") _, out("v11") _,
                out("v12") _, out("v13") _, out("v14") _, out("v15") _,
                out("v16") _, out("v17") _, out("v18") _, out("v19") _,
                out("v20") _, out("v21") _, out("v22") _, out("v23") _,
                out("v24") _, out("v25") _, out("v26") _, out("v27") _,
                out("v28") _, out("v29") _, out("v30") _, out("v31") _,
                options(nostack)
            );
        }
        // The 16 registers of a PC; the rest of the values is only copied.
        #[cfg(target_arch = "x86_64")]
        unsafe {
            after[16..].copy_from_slice(&values[16..]);
            core::arch::asm!(
                "movups xmm0, [{i} + 0]",
                "movups xmm1, [{i} + 16]",
                "movups xmm2, [{i} + 32]",
                "movups xmm3, [{i} + 48]",
                "movups xmm4, [{i} + 64]",
                "movups xmm5, [{i} + 80]",
                "movups xmm6, [{i} + 96]",
                "movups xmm7, [{i} + 112]",
                "movups xmm8, [{i} + 128]",
                "movups xmm9, [{i} + 144]",
                "movups xmm10, [{i} + 160]",
                "movups xmm11, [{i} + 176]",
                "movups xmm12, [{i} + 192]",
                "movups xmm13, [{i} + 208]",
                "movups xmm14, [{i} + 224]",
                "movups xmm15, [{i} + 240]",
                "2: dec {n}",
                "jnz 2b",
                "movups [{o} + 0], xmm0",
                "movups [{o} + 16], xmm1",
                "movups [{o} + 32], xmm2",
                "movups [{o} + 48], xmm3",
                "movups [{o} + 64], xmm4",
                "movups [{o} + 80], xmm5",
                "movups [{o} + 96], xmm6",
                "movups [{o} + 112], xmm7",
                "movups [{o} + 128], xmm8",
                "movups [{o} + 144], xmm9",
                "movups [{o} + 160], xmm10",
                "movups [{o} + 176], xmm11",
                "movups [{o} + 192], xmm12",
                "movups [{o} + 208], xmm13",
                "movups [{o} + 224], xmm14",
                "movups [{o} + 240], xmm15",
                i = in(reg) values.as_ptr(),
                o = in(reg) after.as_mut_ptr(),
                n = inout(reg) 10_000_000u64 => _,
                out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
                out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
                out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
                options(nostack)
            );
        }
        if after != values {
            return 1;
        }
    }
    0
}

/// Two copies store different values at the same address; neither may see the other's.
fn isolate(value: u64) -> u32 {
    static SHARED_ADDRESS: AtomicU64 = AtomicU64::new(0);
    if SHARED_ADDRESS.load(Ordering::Relaxed) != 0 {
        return 1;
    }
    SHARED_ADDRESS.store(value, Ordering::Relaxed);
    sleep_ms(30);
    (SHARED_ADDRESS.load(Ordering::Relaxed) != value) as u32
}

/// Starts a program and hands `cap` over without keeping a copy.
fn give(name: &str, arg: u64, cap: Cap) -> Result<u64, SysError> {
    let pid = spawn_with(name, arg, cap)?;
    cap.close()?;
    Ok(pid)
}

/// The first message carries the endpoint to answer on; then doubles every number.
fn echo() -> Result<(), SysError> {
    let requests = startup_cap().ok_or(SysError::Invalid)?;
    let mut buf = [0; 8];
    let reply = requests.receive(&mut buf)?.cap.ok_or(SysError::Invalid)?;
    loop {
        match requests.receive(&mut buf) {
            Ok(_) => reply.send(&(u64::from_ne_bytes(buf) * 2).to_ne_bytes())?,
            Err(SysError::Closed) => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

/// Runs an echo server and talks to it for `rounds` messages.
fn echo_rounds(rounds: u64) -> Result<bool, SysError> {
    let (requests, replies) = (endpoint()?, endpoint()?);
    let server = give("selftest", ECHO, requests.restrict(Rights::READ)?)?;
    let to_server = requests.restrict(Rights::WRITE)?;
    let answer_here = replies.restrict(Rights::WRITE)?;
    to_server.send_with(&[], answer_here)?;
    answer_here.close()?;
    let mut ok = true;
    let mut buf = [0; MAX_MESSAGE];
    for i in 0..rounds {
        to_server.send(&i.to_ne_bytes())?;
        let r = replies.receive(&mut buf)?;
        ok &= r.len == 8 && r.sender == server && buf[..8] == (i * 2).to_ne_bytes();
    }
    // The server ends when the last sender is gone.
    requests.close()?;
    to_server.close()?;
    replies.close()?;
    Ok(wait(server)? == 0 && ok)
}

fn slow_reader() -> u32 {
    let Some(from) = startup_cap() else { return 1 };
    sleep_ms(50);
    let mut buf = [0; 8];
    for expected in 0..100u64 {
        if from.receive(&mut buf).is_err() || u64::from_ne_bytes(buf) != expected {
            return 1;
        }
    }
    (from.receive(&mut buf).err() != Some(SysError::Closed)) as u32
}

fn backpressure() -> Result<bool, SysError> {
    let e = endpoint()?;
    let reader = give("selftest", SLOW_READER, e.restrict(Rights::READ)?)?;
    let start = time_ms();
    for i in 0..100u64 {
        e.send(&i.to_ne_bytes())?;
    }
    let waited = time_ms() - start;
    // With our copy gone nobody can send, so the reader sees "closed".
    e.close()?;
    Ok(wait(reader)? == 0 && waited >= 40)
}

fn shared_writer() -> Result<(), SysError> {
    let words = startup_cap().ok_or(SysError::Invalid)?.map(true)?;
    for (i, w) in words.iter().enumerate() {
        w.store(i as u64 * 3, Ordering::Relaxed);
    }
    Ok(())
}

/// Holds a read-only capability: may look, may not map writable, dies on a write.
fn shared_reader() -> u32 {
    let Some(cap) = startup_cap() else { return 1 };
    if cap.map(true).err() != Some(SysError::Denied) {
        return 2;
    }
    let Ok(words) = cap.map(false) else { return 3 };
    if words[5].load(Ordering::Relaxed) != 15 {
        return 4;
    }
    words[5].store(0, Ordering::Relaxed);
    5
}

fn sharing() -> Result<bool, SysError> {
    let cap = shared_memory(20_000)?;
    let words = cap.map(true)?;
    let zeroed = words.iter().all(|w| w.load(Ordering::Relaxed) == 0);
    let wrote = wait(spawn_with("selftest", SHARED_WRITER, cap)?)? == 0;
    let seen = (0..words.len()).all(|i| words[i].load(Ordering::Relaxed) == i as u64 * 3);
    let read_only = cap.restrict(Rights::READ)?;
    let reader = wait(spawn_with("selftest", SHARED_READER, read_only)?)?;
    Ok(zeroed && wrote && seen && words.len() == 2560 && fault_class(reader) == Some(DATA_ABORT))
}

/// Takes turns with a partner through shared memory, never yielding.
fn ping(me: u64) -> u32 {
    let Some(words) = startup_cap().and_then(|c| c.map(true).ok()) else { return 1 };
    take_turns(words, me)
}

const TURNS: u64 = 2000;

fn take_turns(words: &[AtomicU64], me: u64) -> u32 {
    let give_up = time_ms() + 5000;
    for turn in (me..TURNS).step_by(2) {
        let mut spins = 0u32;
        while words[0].load(Ordering::Acquire) != turn {
            core::hint::spin_loop();
            spins += 1;
            if spins % 100_000 == 0 && time_ms() > give_up {
                return 1;
            }
        }
        words[0].store(turn + 1, Ordering::Release);
    }
    0
}

/// Two programs passing a turn 2000 times: with one CPU each hand-over costs a time
/// slice (10 ms), so finishing quickly proves both really run at once.
fn parallel() -> Result<bool, SysError> {
    let cap = shared_memory(8)?;
    let words = cap.map(true)?;
    let partner = spawn_with("selftest", PING, cap)?;
    let start = time_ms();
    let mine = take_turns(words, 0);
    let took = time_ms() - start;
    println!("[selftest]      {} hand-overs between CPUs took {} ms", TURNS, took);
    Ok(mine == 0 && wait(partner)? == 0 && took < 2000)
}

/// Freed memory goes back at once, and cannot be used any more.
fn returning() -> Result<bool, SysError> {
    const SIZE: usize = 32 << 20;
    let before = free_memory();
    let mut large = Vec::<u8>::with_capacity(SIZE);
    large.resize(SIZE, 1);
    let used = before.saturating_sub(free_memory());
    drop(large);
    let kept = before.saturating_sub(free_memory());
    // Many small ones, too.
    let small: Vec<Vec<u8>> = (0..4096).map(|_| alloc::vec![2; 4000]).collect();
    drop(small);
    let kept_small = before.saturating_sub(free_memory());
    let crashed = fault_class(wait(spawn("selftest", USE_RETURNED)?)?) == Some(DATA_ABORT);
    // Addresses are used again, so this does not run out of them.
    for _ in 0..200 {
        let again = alloc::vec![0u8; SIZE];
        if again[SIZE / 2] != 0 {
            return Ok(false);
        }
    }
    let ok = used >= SIZE as u64 && kept < 2 << 20 && kept_small < 3 << 20 && crashed;
    if !ok {
        println!("[selftest]      used {used}, kept {kept} and {kept_small}, crashed {crashed}");
    }
    Ok(ok)
}

fn threads() -> Result<bool, SysError> {
    static COUNT: Mutex<u64> = Mutex::new(0);
    static QUEUE: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    static ADDED: Condvar = Condvar::new();
    let before = free_memory();
    let own = pid();
    let mut all = Vec::new();
    for _ in 0..4 {
        all.push(thread::spawn(move || {
            for i in 0..20_000 {
                *COUNT.lock() += 1;
                if i % 100 == 0 {
                    drop(black_box(alloc::vec![1u8; 100 + i]));
                }
            }
            pid() == own
        })?);
    }
    let same = all.into_iter().map(|t| t.join()).fold(true, |a, b| a & b);
    let reader = thread::spawn(|| {
        let (mut sum, mut got) = (0, 0);
        while got < 1000 {
            let mut queue = QUEUE.lock();
            while queue.is_empty() {
                queue = ADDED.wait(queue);
            }
            got += queue.len();
            sum += queue.drain(..).sum::<u64>();
        }
        sum
    })?;
    for i in 0..1000 {
        QUEUE.lock().push(i);
        ADDED.notify_one();
    }
    let sum = reader.join();
    // Many, one after the other: their stacks and slots are used again.
    let mut last = 0;
    for i in 0..200u64 {
        last = thread::spawn(move || i)?.join();
    }
    let kept = before.saturating_sub(free_memory());
    let crash = wait(spawn("selftest", THREAD_CRASH)?)?;
    let count = *COUNT.lock();
    let ok = same && count == 80_000 && sum == 499_500 && last == 199 && kept < 2 << 20;
    if !ok {
        println!("[selftest]      same {same}, count {count}, sum {sum}, last {last}, kept {kept}");
    }
    Ok(ok && fault_class(crash) == Some(DATA_ABORT))
}

fn threads_end() -> Result<bool, SysError> {
    let before = free_memory();
    for _ in 0..5 {
        let start = time_ms();
        if wait(spawn("selftest", THREADS_LEFT)?)? != 5 || time_ms() - start > 300 {
            return Ok(false);
        }
    }
    let busy = spawn("selftest", THREADS_LEFT)?;
    sleep_ms(5);
    kill(busy)?;
    Ok(wait(busy)? == STATUS_KILLED && free_memory() + (1 << 20) > before)
}

/// Passes on what arrives in the inbox.
/// Threads that do at the same time what the kernel does partly without its lock. Returns
/// only if something is wrong.
fn churn_until_ended() -> u32 {
    const SIZE: u64 = 64 * 1024;
    const MAP: u64 = 11;
    const UNMAP: u64 = 37;
    static USERS: AtomicU64 = AtomicU64::new(0);
    static WRONG: AtomicU64 = AtomicU64::new(0);
    let Ok([place, ..]) = syscall(MAP, [SIZE, 0, 0, 0]) else { return 1 };
    let _ = syscall(UNMAP, [place, SIZE, 0, 0]);
    // Two want the same addresses: only one may get them, and always empty.
    let same_place = move || loop {
        if syscall(MAP, [SIZE, place, 0, 0]).is_ok() {
            let first = USERS.fetch_add(1, Ordering::SeqCst) == 0;
            let empty = (0..SIZE).step_by(4096).all(|i| unsafe {
                let at = (place + i) as *mut u64;
                at.read_volatile() == 0 && { at.write_volatile(1); true }
            });
            USERS.fetch_sub(1, Ordering::SeqCst);
            if !first || !empty || syscall(UNMAP, [place, SIZE, 0, 0]).is_err() {
                WRONG.store(1, Ordering::SeqCst);
            }
        }
    };
    let threads = [
        thread::spawn(same_place),
        thread::spawn(same_place),
        thread::spawn(|| loop {
            let Ok(memory) = shared_memory(SIZE as usize) else { continue };
            if let Ok((at, _)) = memory.map_raw(true) {
                let _ = unsafe { unmap(at) };
            }
            let _ = memory.close();
        }),
        thread::spawn(|| loop {
            let _ = run(EXIT_7);
        }),
    ];
    if threads.iter().any(|t| t.is_err()) {
        return 1;
    }
    while WRONG.load(Ordering::SeqCst) == 0 {
        sleep_ms(1);
    }
    2
}

/// Starts a new program as soon as one of its own is ended.
fn regrow() -> u32 {
    for _ in 0..6 {
        core::mem::forget(thread::spawn(|| loop {
            let _ = run(HEAVY);
        }));
    }
    loop {
        sleep_ms(1000);
    }
}

/// What this program was left with after it ended others. Those that ran on another CPU may
/// need a moment to end; one that escaped stays for 10 seconds.
fn left_after_ending() -> Result<Vec<u32>, SysError> {
    let me = pid() as u32;
    let start = time_ms();
    loop {
        let left: Vec<u32> = processes()?.iter().filter(|p| p.parent == me).map(|p| p.pid).collect();
        if left.is_empty() || time_ms() - start > 3000 {
            return Ok(left);
        }
        sleep_ms(1);
    }
}

fn none_escapes() -> Result<bool, SysError> {
    let mut escaped = 0;
    for round in 0..30 {
        let child = spawn("selftest", REGROW)?;
        sleep_ms(10 + round % 7);
        kill_all(child)?;
        wait(child)?;
        for p in left_after_ending()? {
            escaped += 1;
            let _ = kill_all(p as u64);
        }
    }
    if escaped > 0 {
        println!("[selftest]      {escaped} escaped");
    }
    Ok(escaped == 0)
}

fn ended_in_the_middle() -> Result<bool, SysError> {
    let mut ok = true;
    for round in 0..40 {
        let child = spawn("selftest", CHURN)?;
        sleep_ms(round % 13);
        kill_all(child)?;
        ok &= wait(child)? & STATUS_KILLED != 0;
    }
    Ok(ok && left_after_ending()?.is_empty())
}

fn two_ends() -> Result<(), SysError> {
    let to = startup_cap().ok_or(SysError::Invalid)?;
    let from = env::inbox().ok_or(SysError::Invalid)?;
    let mut buf = [0; 8];
    while let Ok(r) = from.receive(&mut buf) {
        to.send(&buf[..r.len])?;
    }
    Ok(())
}

/// Two programs in a row, connected like in `a | b`.
fn pipe_through() -> Result<bool, SysError> {
    let ends = [endpoint()?, endpoint()?, endpoint()?];
    let mut pids = [0; 2];
    for i in 0..2 {
        let (to, from) = (ends[i + 1].restrict(Rights::WRITE)?, ends[i].restrict(Rights::READ)?);
        pids[i] = spawn_with_both("selftest", TWO_ENDS, to, Some(from))?;
        to.close()?;
        from.close()?;
    }
    let (first, last) = (ends[0].restrict(Rights::WRITE)?, ends[2].restrict(Rights::READ)?);
    ends.iter().try_for_each(|e| e.close())?;
    let sender = thread::spawn(move || {
        let sent = (0..100u64).all(|i| first.send(&i.to_ne_bytes()).is_ok());
        sent && first.close().is_ok()
    })?;
    let mut buf = [0; 8];
    for i in 0..100u64 {
        last.receive(&mut buf)?;
        if u64::from_ne_bytes(buf) != i {
            return Ok(false);
        }
    }
    let closed = last.receive(&mut buf).err() == Some(SysError::Closed);
    Ok(sender.join() && closed && wait(pids[0])? == 0 && wait(pids[1])? == 0)
}

/// A parent that never yields must still let its new child run.
fn child_of_busy_parent() -> Result<bool, SysError> {
    let cap = shared_memory(8)?;
    let words = cap.map(true)?;
    // Keep every CPU busy, so the child has to share one.
    let mut busy = [None; 8];
    for b in busy.iter_mut().take(cpu_count() as usize) {
        *b = Some(spawn("selftest", SPIN)?);
    }
    let child = spawn_with("selftest", SHARED_WRITER, cap)?;
    let give_up = time_ms() + 3000;
    let mut ran = false;
    while !ran && time_ms() < give_up {
        ran = words[1].load(Ordering::Relaxed) == 3;
    }
    let mut ok = wait(child)? == 0 && ran;
    for b in busy.into_iter().flatten() {
        ok &= wait(b)? == 0;
    }
    Ok(ok)
}

fn time_limits() -> Result<bool, SysError> {
    let e = endpoint()?;
    let mut buf = [0; MAX_MESSAGE];
    let start = time_ms();
    let timed_out = e.receive_within(&mut buf, 60).err() == Some(SysError::TimedOut);
    let waited = time_ms() - start;
    let mut ok = timed_out && (60..500).contains(&waited);
    // The largest message arrives complete.
    let big: [u8; MAX_MESSAGE] = core::array::from_fn(|i| (i * 7) as u8);
    e.send(&big)?;
    ok &= e.receive_within(&mut buf, 1000)?.len == MAX_MESSAGE && buf == big;
    let mut sent = 0;
    while e.try_send(b"x").is_ok() {
        sent += 1;
    }
    ok &= sent == 8 && e.try_send(b"x").err() == Some(SysError::WouldBlock);
    // A message that comes in time beats the limit.
    let answer = endpoint()?;
    let late = give("selftest", LATE_SENDER, answer.restrict(Rights::WRITE)?)?;
    ok &= answer.receive_within(&mut buf, 5000)?.len == 4;
    Ok(ok && wait(late)? == 0)
}

/// Ends children that are busy, asleep, waiting for a message, or barely started.
fn killing() -> Result<bool, SysError> {
    let mut ok = true;
    for role in [BUSY, SLEEPER, BLOCKED] {
        for delay in [0, 1, 25] {
            let child = spawn("selftest", role)?;
            if delay > 0 {
                sleep_ms(delay);
            }
            kill(child)?;
            ok &= wait(child)? == STATUS_KILLED && kill(child).err() == Some(SysError::NotFound);
        }
    }
    // One that has already ended keeps its own status.
    let child = spawn("selftest", EXIT_7)?;
    sleep_ms(50);
    kill(child)?;
    ok &= wait(child)? == 7;
    let not_mine = [1, 2, pid(), 9999, u64::MAX];
    Ok(ok && not_mine.iter().all(|p| kill(*p).err() == Some(SysError::NotFound)))
}

/// Writes and checks its own part of the disk while others do the same.
/// Starts a program that never ends, reports its pid and waits for it.
fn parent() -> Result<(), SysError> {
    let child = spawn("selftest", BUSY)?;
    startup_cap().ok_or(SysError::Denied)?.send(&child.to_le_bytes())?;
    wait(child).map(drop)
}

/// A child's child can be ended, and each parent learns about its own child.
fn watching() -> Result<bool, SysError> {
    let ends = endpoint()?;
    watch_children(ends)?;
    let mut buf = [0; 16];
    let mut next = || -> Result<Option<(u64, u64)>, SysError> {
        let r = ends.receive_within(&mut buf, 2000)?;
        Ok(ended_child(r.sender, &buf[..r.len]))
    };
    let mut ok = true;
    for _ in 0..40 {
        let pid = spawn("selftest", EXIT_7)?;
        ok &= next()? == Some((pid, 7));
    }
    let faulty = spawn("selftest", FAULT + 4)?;
    ok &= next()?.is_some_and(|(p, status)| p == faulty && fault_class(status) == Some(DATA_ABORT));

    let from = endpoint()?;
    let child = give("selftest", PARENT, from.restrict(Rights::WRITE)?)?;
    let mut grandchild = [0; 8];
    from.receive_within(&mut grandchild, 2000)?;
    kill(u64::from_le_bytes(grandchild))?;
    ok &= next()? == Some((child, 0));

    // If the child ends first, its own child stays in reach.
    let child = give("selftest", PARENT, from.restrict(Rights::WRITE)?)?;
    from.receive_within(&mut grandchild, 2000)?;
    kill(child)?;
    ok &= next()? == Some((child, STATUS_KILLED));
    let grandchild = u64::from_le_bytes(grandchild);
    kill(grandchild)?;
    ok &= next()? == Some((grandchild, STATUS_KILLED));

    // Both at once. The grandchild may still be running on another processor when the child ends.
    let child = give("selftest", PARENT, from.restrict(Rights::WRITE)?)?;
    let mut grandchild = [0; 8];
    from.receive_within(&mut grandchild, 2000)?;
    kill_all(child)?;
    let grandchild = u64::from_le_bytes(grandchild);
    let first = next()?;
    ok &= first == Some((child, STATUS_KILLED)) || first == Some((grandchild, STATUS_KILLED)) && next()? == Some((child, STATUS_KILLED));
    let end = time_ms() + 2000;
    while kill(grandchild).is_ok() && time_ms() < end {
        sleep_ms(1);
    }
    ok &= kill(grandchild).err() == Some(SysError::NotFound);
    // Nobody has to wait for them, so nothing is left of them.
    let me = pid() as u32;
    Ok(ok && !processes()?.iter().any(|p| p.parent == me))
}

fn unmapping() -> Result<bool, SysError> {
    let memory = shared_memory(64 * 1024)?;
    let (first, _) = memory.map_raw(true)?;
    let (second, bytes) = memory.map_raw(true)?;
    unsafe { first.write_volatile(42) };
    unsafe { unmap(first)? };
    // The other mapping stays, and so does the content.
    let mut ok = bytes == 64 * 1024 && unsafe { second.read_volatile() } == 42;
    ok &= unsafe { unmap(first) }.is_err() && unsafe { unmap(second.add(4096)) }.is_err();
    for _ in 0..500 {
        let (again, _) = memory.map_raw(false)?;
        ok &= again == first && unsafe { again.read_volatile() } == 42;
        unsafe { unmap(again)? };
    }
    Ok(ok && fault_class(run(USE_UNMAPPED)?) == Some(DATA_ABORT))
}

fn use_unmapped() -> Result<(), SysError> {
    let (at, _) = shared_memory(4096)?.map_raw(true)?;
    unsafe {
        at.write_volatile(1);
        unmap(at)?;
        black_box(at.read_volatile());
    }
    Ok(())
}

fn two_endpoints() -> Result<bool, SysError> {
    let (a, b) = (endpoint()?, endpoint()?);
    let mut buf = [0; 16];
    let start = time_ms();
    let mut ok = receive_any(a, b, &mut buf, Wait::Never).err() == Some(SysError::TimedOut);
    ok &= time_ms() - start < 20;
    ok &= receive_any(a, b, &mut buf, Wait::Ms(30)).err() == Some(SysError::TimedOut);
    ok &= time_ms() - start >= 30;
    b.send(b"second")?;
    a.send(b"first")?;
    for (text, from_second) in [(&b"first"[..], false), (b"second", true)] {
        let (r, second) = receive_any(a, b, &mut buf, Wait::Forever)?;
        ok &= &buf[..r.len] == text && second == from_second && r.sender == pid();
    }
    // Woken up by either one while asleep.
    for (cap, from_second) in [(a, false), (b, true)] {
        // It stays, because its end would wake us as well.
        let sender = give("selftest", LINGERER, cap.restrict(Rights::WRITE)?)?;
        let start = time_ms();
        let (r, second) = receive_any(a, b, &mut buf, Wait::Ms(3000))?;
        ok &= &buf[..r.len] == b"late" && second == from_second && time_ms() - start < 1500;
        kill(sender)?;
        ok &= wait(sender)? == STATUS_KILLED;
    }
    // Closed only when nobody can send to either.
    let (read_a, read_b) = (a.restrict(Rights::READ)?, b.restrict(Rights::READ)?);
    a.close()?;
    ok &= receive_any(read_a, read_b, &mut buf, Wait::Ms(10)).err() == Some(SysError::TimedOut);
    b.close()?;
    let closed = receive_any(read_a, read_b, &mut buf, Wait::Ms(2000)).err();
    Ok(ok && closed == Some(SysError::Closed))
}

/// The receiver learns which capability was used, and nobody can choose that himself.
fn labels() -> Result<bool, SysError> {
    let (own, other) = (endpoint()?, endpoint()?);
    let (five, last) = (own.label(5)?, own.label(MAX_LABEL as u32)?);
    let mut buf = [0; 8];
    let mut ok = true;
    for (cap, label) in [(five, 5), (own, 0), (last, MAX_LABEL as u32)] {
        cap.send(b"x")?;
        let r = own.receive_within(&mut buf, 1000)?;
        ok &= r.label == label && r.sender == pid();
        cap.send(b"x")?;
        let (r, second) = receive_any(other, own, &mut buf, Wait::Ms(1000))?;
        ok &= r.label == label && r.sender == pid() && second;
    }
    // A label cannot be removed, replaced or used to receive.
    ok &= five.label(6).is_err() && five.receive_within(&mut buf, 1).is_err();
    let nothing = five.restrict(Rights::READ)?;
    ok &= nothing.receive_within(&mut buf, 1).is_err() && nothing.label(6).is_err();
    ok &= nothing.send(b"x").is_err();
    nothing.close()?;
    ok &= own.restrict(Rights::WRITE)?.label(6).is_err();
    ok &= own.label(0).is_err() && own.label(MAX_LABEL as u32 + 1).is_err();
    // Passed on in a message it stays what it is.
    other.send_with(b"", five)?;
    let passed = other.receive_within(&mut buf, 1000)?.cap.ok_or(SysError::Invalid)?;
    passed.send(b"x")?;
    ok &= own.receive_within(&mut buf, 1000)?.label == 5;
    for cap in [five, last, passed, other, own] {
        cap.close()?;
    }
    Ok(ok)
}

/// Who may only send to an endpoint cannot make the kernel send there on his behalf.
fn no_forged_notices() -> Result<bool, SysError> {
    let own = endpoint()?;
    let send = own.restrict(Rights::WRITE)?;
    let refused = watch_children(send).is_err();
    own.close()?;
    send.close()?;
    Ok(refused)
}

/// There may be no source of random numbers; then there must be no numbers at all.
fn random_rules() -> bool {
    let (mut a, mut b) = ([0; 100], [0; 100]);
    let fine = match (random(&mut a), random(&mut b)) {
        (Ok(()), Ok(())) => a != b && a[50..].iter().any(|x| *x != a[50]),
        (Err(_), Err(_)) => a == b,
        _ => false,
    };
    let kernel = syscall(new_os_abi::syscall::SyscallNumber::Random as u64, [KERNEL_DATA, 8, 0, 0]);
    fine && kernel.is_err()
}

fn network_rules() -> Result<bool, SysError> {
    let not_a_card = [endpoint()?, shared_memory(4096)?, Cap(0), Cap(12345)];
    Ok(not_a_card
        .iter()
        .all(|c| c.send_frame(&[0; 60]).is_err() && c.play_sound(&[0; SOUND_PART]).is_err() && c.play_sound(&[]).is_err() && c.listen_to_network(*c).is_err()))
}

fn screen_rules() -> Result<bool, SysError> {
    let not_a_screen = [endpoint()?, shared_memory(4096)?, Cap(0), Cap(12345)];
    Ok(not_a_screen.iter().all(|c| {
        c.screen_size().is_err()
            && c.screen_flush(0, 0, 1, 1).is_err()
            && c.listen_to_input(*c).is_err()
    }))
}

fn disk_user() -> Result<(), SysError> {
    let disk = startup_cap().ok_or(SysError::Invalid)?;
    let first = 64 + pid() % 128 * 16;
    let mut data = alloc::vec![0u8; MAX_DISK_RUN * DISK_BLOCK];
    let mut back = data.clone();
    for round in 0..20u64 {
        let len = (1 + round as usize % MAX_DISK_RUN) * DISK_BLOCK;
        for (i, b) in data[..len].iter_mut().enumerate() {
            *b = (i as u64 * 13 + round + pid()) as u8;
        }
        disk.disk_write(first, &data[..len])?;
        disk.disk_flush()?;
        disk.disk_read(first, &mut back[..len])?;
        if back[..len] != data[..len] {
            return Err(SysError::Invalid);
        }
    }
    Ok(())
}

/// Writes without a pause, so it is nearly always in the middle of a request.
fn disk_hammer() -> Result<(), SysError> {
    let disk = startup_cap().ok_or(SysError::Invalid)?;
    let data = alloc::vec![0xAA; MAX_DISK_RUN * DISK_BLOCK];
    loop {
        disk.disk_write(3000, &data)?;
    }
}

fn disk_rules(disk: Cap) -> Result<bool, SysError> {
    let blocks = disk.disk_blocks()?;
    let mut block = [0u8; DISK_BLOCK];
    let raw = |n: u64, at: u64, ptr: u64, count: u64| syscall(n, [disk.0, at, ptr, count]).err();
    let here = block.as_mut_ptr() as u64;
    let (invalid, fault) = (Some(SysError::Invalid), Some(SysError::Fault));
    let mut ok = blocks >= 4096;
    for n in [23, 24] {
        ok &= raw(n, blocks, here, 1) == invalid && raw(n, u64::MAX, here, 1) == invalid;
        ok &= raw(n, blocks - 1, here, 2) == invalid && raw(n, 0, here, 0) == invalid;
        ok &= raw(n, 0, here, 17) == invalid && raw(n, 0, here, u64::MAX) == invalid;
        ok &= raw(n, 0, KERNEL_DATA, 1) == fault && raw(n, 0, layout::STACK_TOP - 8, 1) == fault;
    }
    ok &= raw(23, 0, main as *const () as u64, 1) == fault; // Reading into program code.
    let read_only = disk.restrict(Rights::READ)?;
    ok &= read_only.disk_write(0, &block).err() == Some(SysError::Denied);
    ok &= read_only.disk_read(blocks - 1, &mut block).is_ok();
    ok &= endpoint()?.disk_read(0, &mut block).err() == invalid;
    Ok(ok)
}

/// Several programs use the disk while others are ended in the middle of a request.
fn disk_storm(disk: Cap) -> Result<bool, SysError> {
    let users = [spawn_with("selftest", DISK_USER, disk)?, spawn_with("selftest", DISK_USER, disk)?];
    let mut ok = true;
    for i in 0..40 {
        let victim = spawn_with("selftest", DISK_HAMMER, disk)?;
        sleep_ms(2 + i % 5);
        kill(victim)?;
        ok &= wait(victim)? == STATUS_KILLED;
    }
    for pid in users {
        ok &= wait(pid)? == 0;
    }
    ok &= run_with(DISK_USER, disk)? == 0;
    Ok(ok)
}

fn run_with(role: u64, cap: Cap) -> Result<u64, SysError> {
    wait(spawn_with("selftest", role, cap)?)
}

/// Everything at once; many copies run in parallel.
fn stress() -> Result<(), SysError> {
    for round in 0..15 {
        let cap = shared_memory(4096 * (1 + round % 3))?;
        let child = spawn_with("selftest", SHARED_WRITER, cap)?;
        let echoed = echo_rounds(20)?;
        let crashed = fault_class(run(FAULT)?) == Some(DATA_ABORT);
        let words = cap.map(false)?;
        if wait(child)? != 0 || !echoed || !crashed || words[7].load(Ordering::Relaxed) != 21 {
            return Err(SysError::Invalid);
        }
        cap.close()?;
    }
    Ok(())
}

const BIG_BYTES: usize = 480 << 20;
const LARGE_BYTES: usize = 1200 << 20;

/// Fills 480 MiB, waits until all partners have done the same, then checks it.
fn big() -> Result<(), SysError> {
    let words = startup_cap().ok_or(SysError::Invalid)?.map(true)?;
    let mem = map_mem(BIG_BYTES)?;
    let tag = |page: usize| (page as u64) << 16 | pid();
    for (page, bytes) in mem.chunks_exact_mut(4096).enumerate() {
        bytes[4088..].copy_from_slice(&tag(page).to_ne_bytes());
    }
    words[0].fetch_add(1, Ordering::AcqRel);
    while words[0].load(Ordering::Acquire) < words[1].load(Ordering::Acquire) {
        if words[2].load(Ordering::Acquire) != 0 {
            return Err(SysError::NoMemory);
        }
        sleep_ms(5);
    }
    let ok = mem.chunks_exact(4096).enumerate().all(|(p, b)| b[4088..] == tag(p).to_ne_bytes());
    if ok { Ok(()) } else { Err(SysError::Invalid) }
}

/// One program with much more than 512 MiB; it leaves something to the others all the same.
fn large() -> Result<bool, SysError> {
    let mem = map_mem(LARGE_BYTES)?;
    let mut ok = mem.chunks_exact(4096).all(|b| b[0] == 0);
    for (page, bytes) in mem.chunks_exact_mut(4096).enumerate() {
        bytes[..8].copy_from_slice(&page.to_ne_bytes());
    }
    ok &= mem.chunks_exact(4096).enumerate().all(|(page, b)| b[..8] == page.to_ne_bytes());
    // Given back and used again, across the borders of tables.
    ok &= unsafe { unmap_mem(mem.as_mut_ptr(), LARGE_BYTES) };
    ok &= map_mem(LARGE_BYTES)?.chunks_exact(4096).all(|b| b[0] == 0);
    while map_mem(1 << 20).is_ok() {}
    let left = free_memory();
    println!("[selftest]      {} MiB are left to the others", left >> 20);
    Ok(ok && left > 128 << 20 && run(EXIT_7)? == 7)
}

fn lots_of_ram(copies: u64) -> Result<bool, SysError> {
    let cap = shared_memory(24)?;
    let words = cap.map(true)?;
    words[1].store(copies, Ordering::Release);
    let mut pids = [None; 8];
    for p in pids.iter_mut().take(copies as usize) {
        *p = Some(spawn_with("selftest", BIG, cap)?);
    }
    let mut ok = true;
    for p in pids.into_iter().flatten() {
        let one = wait(p)? == 0;
        if !one {
            words[2].store(1, Ordering::Release); // Release the others.
        }
        ok &= one;
    }
    Ok(ok)
}

/// Runs `f` twice; the first run may grow kernel pools, the second must cost nothing.
fn no_leak(mut f: impl FnMut() -> bool) -> bool {
    let first = f();
    let free = free_memory();
    first && f() && free_memory() == free
}

struct Report {
    failed: u32,
}

impl Report {
    fn check(&mut self, what: &str, ok: bool) {
        println!("[selftest] {} {}", if ok { "ok  " } else { "FAIL" }, what);
        self.failed += !ok as u32;
    }
}

fn run(role: u64) -> Result<u64, SysError> {
    wait(spawn("selftest", role)?)
}

fn cap_rules() -> Result<bool, SysError> {
    let mut ok = true;
    let mut buf = [0; 8];
    let e = endpoint()?;
    let (tx, rx) = (e.restrict(Rights::WRITE)?, e.restrict(Rights::READ)?);
    let denied = Some(SysError::Denied);
    ok &= tx.receive(&mut buf).err() == denied && rx.send(b"x").err() == denied;
    // Restricting never adds rights.
    ok &= tx.restrict(Rights::READ.union(Rights::WRITE))?.receive(&mut buf).err() == denied;
    ok &= Cap(e.0 + 1000).send(b"x").err() == denied && Cap(12345).send(b"x").err() == denied;
    ok &= tx.send_with(b"x", rx).err() == denied; // Receiving ends must not travel.
    ok &= tx.send(&[0; MAX_MESSAGE + 1]).err() == Some(SysError::Invalid);
    ok &= tx.map(false).err() == denied && rx.map(false).err() == Some(SysError::Invalid);
    // A failed receive keeps the message.
    tx.send(b"12345678")?;
    let into_kernel = syscall(6, [rx.0, KERNEL_DATA, 8, 0]);
    let into_code = syscall(6, [rx.0, main as *const () as u64, 8, 0]);
    ok &= into_kernel == Err(SysError::Fault) && into_code == Err(SysError::Fault);
    ok &= rx.receive(&mut buf[..4]).err() == Some(SysError::Invalid);
    ok &= rx.receive(&mut buf)?.len == 8 && &buf == b"12345678";
    // Closed capabilities stop working, and closing twice is an error.
    tx.close()?;
    ok &= tx.send(b"x").err() == denied && tx.close().err() == denied;
    // The table is limited but recovers.
    let mut extra = [Cap(0); 64];
    let mut n = 0;
    while let Ok(c) = e.restrict(Rights::NONE) {
        extra[n] = c;
        n += 1;
    }
    ok &= n > 0 && endpoint().err() == Some(SysError::NoMemory);
    for c in &extra[..n] {
        c.close()?;
    }
    Ok(ok && endpoint().is_ok())
}

fn run_all() -> u32 {
    let mut r = Report { failed: 0 };

    const WRITE: u64 = 1;
    let bad = Err(SysError::Fault);
    let write = |ptr: u64, len: u64| syscall(WRITE, [ptr, len, 0, 0]);
    r.check("write() rejects kernel pointer", write(KERNEL_DATA, 8) == bad);
    r.check("write() rejects null", write(0, 8) == bad);
    r.check("write() rejects wrapping pointer", write(u64::MAX - 3, 8) == bad);
    r.check(
        "write() rejects buffer running off the stack",
        write(layout::STACK_TOP - 4, 8) == bad,
    );
    r.check("unknown system call is an error", syscall(999, [0; 4]) == Err(SysError::Invalid));
    r.check("unknown program is an error", spawn("nope", 0) == Err(SysError::NotFound));
    r.check("cannot wait for a stranger", wait(1) == Err(SysError::NotFound));
    r.check("exit code reaches parent", run(EXIT_7) == Ok(7));

    // More programs that never yield than CPUs must not stop this one from waking.
    let start = time_ms();
    let count = cpu_count() as usize + 1;
    let mut spinners = [Ok(0); 9];
    for s in &mut spinners[..count] {
        *s = spawn("selftest", SPIN);
    }
    let mut worst = 0;
    for _ in 0..5 {
        let before = time_ms();
        sleep_ms(20);
        worst = worst.max(time_ms() - before);
    }
    let woke = time_ms() - start;
    let mut intact = true;
    for s in &spinners[..count] {
        intact &= s.and_then(wait) == Ok(0);
    }
    let spun = time_ms() - start;
    println!("[selftest]      20 ms sleep took at most {} ms; spinners ran {} ms", worst, spun);
    r.check("busy programs are preempted", woke < 350 && spun >= 400 && worst < 150);
    r.check("FP registers survive preemption", intact);

    let twins = [spawn("selftest", ISOLATE + 1), spawn("selftest", ISOLATE + 2)];
    r.check("processes have private memory", twins.map(|p| p.and_then(wait)) == [Ok(0), Ok(0)]);

    for (i, (what, class)) in FAULTS.iter().enumerate() {
        let killed = run(FAULT + i as u64).ok().and_then(fault_class);
        r.check(what, killed == Some(*class));
    }

    let mem_ok = map_mem(300_000).is_ok_and(|m| {
        let zeroed = m.iter().all(|b| *b == 0);
        m.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
        zeroed && m.iter().enumerate().all(|(i, b)| *b == i as u8)
    });
    r.check("map_mem gives zeroed, usable memory", mem_ok);
    r.check(
        "impossible map_mem fails cleanly",
        syscall(11, [u64::MAX, 0, 0, 0]) == Err(SysError::NoMemory),
    );

    for (i, (what, _)) in GROUPS.iter().enumerate() {
        if i < GROUPS.len() - 1 || cpu_count() > 1 {
            r.check(what, no_leak(|| run(GROUP + i as u64) == Ok(0)));
        }
    }
    let list = syscall(21, [KERNEL_DATA, 4096, 0, 0]);
    r.check("labelled capabilities", labels() == Ok(true));
    r.check("kernel notices cannot be forged", no_forged_notices() == Ok(true));
    r.check("random numbers", random_rules());
    r.check("only the network card is one", network_rules() == Ok(true));
    r.check("process list rejects kernel pointer", list == Err(SysError::Fault));
    let me = processes().is_ok_and(|l| {
        l.iter().any(|p| p.pid as u64 == pid() && p.name.starts_with(b"selftest\0") && p.active == 1)
    });
    r.check("process list shows this program", me);
    if let Some(disk) = startup_cap() {
        r.check("disk access rules", disk_rules(disk) == Ok(true));
        let storm = || disk_storm(disk) == Ok(true);
        r.check("programs share the disk, some ended mid-request", no_leak(storm));
    }

    let start = time_ms();
    let storm = || {
        let workers = [0; 6].map(|_| spawn("selftest", STRESS));
        workers.map(|p| p.and_then(wait)) == [Ok(0); 6]
    };
    r.check("stress: 6 programs using everything, no leak", no_leak(storm));
    println!("[selftest]      stress took {} ms", time_ms() - start);

    let copies = (free_memory() / BIG_BYTES as u64).min(5);
    if copies >= 3 {
        println!("[selftest]      filling {} x 480 MiB", copies);
        r.check("more than 1 GiB of RAM in use at once", lots_of_ram(copies) == Ok(true));
    }

    if free_memory() >= 3 << 29 {
        r.check("one program with 1200 MiB", no_leak(|| run(LARGE) == Ok(0)));
    }

    let free = free_memory();
    let churn = (0..100).all(|_| run(EXIT_7) == Ok(7));
    r.check("100 programs start and stop, no memory leak", churn && free_memory() == free);
    r.check("using up all memory is survivable", run(HOG) == Ok(0) && free_memory() == free);

    let mut pids = [0; 64];
    let mut n = 0;
    while let Ok(pid) = spawn("selftest", SLEEPER) {
        pids[n] = pid;
        n += 1;
    }
    let all_ended = pids[..n].iter().all(|p| wait(*p) == Ok(0));
    r.check("full process table is an error, then recovers", n > 0 && all_ended && run(EXIT_7) == Ok(7));

    let orphaner = run(ORPHANER) == Ok(0);
    sleep_ms(250);
    r.check("orphans are cleaned up", orphaner && free_memory() == free);

    println!("[selftest] {}", if r.failed == 0 { "ALL PASSED" } else { "FAILED" });
    r.failed
}
