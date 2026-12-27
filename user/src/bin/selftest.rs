//! Boot-time proof of the Stage 1 kernel guarantees. `scripts/boot_test.py` runs it.
//!
//! The same program plays every role; `arg` selects one.
#![no_std]
#![no_main]

use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};
use vayra_user::*;

entry!(main);

const SPIN: u64 = 1;
const EXIT_7: u64 = 2;
const SLEEPER: u64 = 3;
const HOG: u64 = 4;
const ORPHANER: u64 = 5;
const FAULT: u64 = 100;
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
        n if n >= ISOLATE => isolate(n),
        n => do_fault(n - FAULT),
    }
}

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
        _ => unsafe { core::arch::asm!("mrs {}, sctlr_el1", out(reg) _) },
    }
    0
}

#[inline(never)]
fn recurse(n: u64) -> u64 {
    let pad = black_box([n; 32]);
    recurse(n + 1) + pad[(n % 32) as usize]
}

/// Burns CPU without ever yielding, checking that all 32 FP/SIMD registers
/// survive preemption. Each process uses its own values.
fn spin() -> u32 {
    let mut values = [0u128; 32];
    for (i, v) in values.iter_mut().enumerate() {
        *v = u128::from_ne_bytes([(pid() as u8).wrapping_mul(37).wrapping_add(i as u8); 16]);
    }
    let end = time_ms() + 400;
    while time_ms() < end {
        let mut after = [0u128; 32];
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

fn run_all() -> u32 {
    let mut r = Report { failed: 0 };

    const WRITE: u64 = 1;
    let bad = Err(SysError::Fault);
    r.check("write() rejects kernel pointer", syscall(WRITE, KERNEL_DATA, 8, 0) == bad);
    r.check("write() rejects null", syscall(WRITE, 0, 8, 0) == bad);
    r.check("write() rejects wrapping pointer", syscall(WRITE, u64::MAX - 3, 8, 0) == bad);
    r.check(
        "write() rejects buffer running off the stack",
        syscall(WRITE, layout::STACK_TOP - 4, 8, 0) == bad,
    );
    r.check("unknown system call is an error", syscall(999, 0, 0, 0) == Err(SysError::Invalid));
    r.check("unknown program is an error", spawn("nope", 0) == Err(SysError::NotFound));
    r.check("cannot wait for a stranger", wait(1) == Err(SysError::NotFound));
    r.check("exit code reaches parent", run(EXIT_7) == Ok(7));

    // Two programs that never yield must not stop this one from waking on time.
    let start = time_ms();
    let spinners = [spawn("selftest", SPIN), spawn("selftest", SPIN)];
    let mut worst = 0;
    for _ in 0..5 {
        let before = time_ms();
        sleep_ms(20);
        worst = worst.max(time_ms() - before);
    }
    let woke = time_ms() - start;
    let statuses = spinners.map(|p| p.and_then(wait));
    let spun = time_ms() - start;
    println!("[selftest]      20 ms sleep took at most {} ms; spinners ran {} ms", worst, spun);
    r.check("busy programs are preempted", woke < 350 && spun >= 400 && worst < 150);
    r.check("FP registers survive preemption", statuses == [Ok(0), Ok(0)]);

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
        syscall(11, u64::MAX, 0, 0) == Err(SysError::NoMemory),
    );

    let free = free_memory();
    let churn = (0..100).all(|_| run(EXIT_7) == Ok(7));
    r.check("100 programs start and stop, no memory leak", churn && free_memory() == free);
    r.check("using up all memory is survivable", run(HOG) == Ok(0) && free_memory() == free);

    let mut pids = [0; 32];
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
