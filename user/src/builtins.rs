//! What the compiler calls to copy, fill and compare memory. On ARM these come with Rust; on
//! a PC, programs are built with the tools for Linux, which leave them to the C library.

#![allow(suspicious_runtime_symbol_definitions)] // `u8` instead of `c_void`.

use core::arch::asm;
use core::arch::x86_64::{__m128i, _mm_loadu_si128, _mm_set1_epi8, _mm_storeu_si128};

/// From here on, the one instruction for all of it is faster than a loop.
const LONG: usize = 512;

unsafe fn load(p: *const u8) -> __m128i {
    _mm_loadu_si128(p.cast())
}

unsafe fn store(p: *mut u8, v: __m128i) {
    _mm_storeu_si128(p.cast(), v)
}

/// Up to 16 bytes. Everything is read before anything is written.
#[inline(always)]
unsafe fn copy_short(to: *mut u8, from: *const u8, n: usize) {
    macro_rules! ends {
        ($t:ty) => {{
            let last = n - core::mem::size_of::<$t>();
            let (a, b) = (from.cast::<$t>().read_unaligned(), from.add(last).cast::<$t>().read_unaligned());
            to.cast::<$t>().write_unaligned(a);
            to.add(last).cast::<$t>().write_unaligned(b);
        }};
    }
    match n {
        0 => {}
        1 => *to = *from,
        2..=3 => ends!(u16),
        4..=7 => ends!(u32),
        _ => ends!(u64),
    }
}

#[no_mangle]
unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    if n <= 16 {
        copy_short(to, from, n);
    } else if n < LONG {
        let last = load(from.add(n - 16));
        let mut i = 0;
        while i + 16 < n {
            store(to.add(i), load(from.add(i)));
            i += 16;
        }
        store(to.add(n - 16), last);
    } else {
        asm!("rep movsb", inout("rcx") n => _, inout("rdi") to => _, inout("rsi") from => _,
            options(nostack, preserves_flags));
    }
    to
}

#[no_mangle]
unsafe extern "C" fn memmove(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    if n <= 16 {
        copy_short(to, from, n);
    } else if (to as usize).wrapping_sub(from as usize) >= n {
        // Forwards: what is overwritten has been read already.
        if (from as usize).wrapping_sub(to as usize) >= n {
            return memcpy(to, from, n);
        }
        let last = load(from.add(n - 16));
        let mut i = 0;
        while i + 16 < n {
            store(to.add(i), load(from.add(i)));
            i += 16;
        }
        store(to.add(n - 16), last);
    } else {
        let first = load(from);
        let mut i = n;
        while i > 16 {
            i -= 16;
            store(to.add(i), load(from.add(i)));
        }
        store(to, first);
    }
    to
}

#[no_mangle]
unsafe extern "C" fn memset(to: *mut u8, byte: i32, n: usize) -> *mut u8 {
    if (16..LONG).contains(&n) {
        let all = _mm_set1_epi8(byte as i8);
        let mut i = 0;
        while i + 16 < n {
            store(to.add(i), all);
            i += 16;
        }
        store(to.add(n - 16), all);
    } else {
        asm!("rep stosb", inout("rcx") n => _, inout("rdi") to => _, in("al") byte as u8,
            options(nostack, preserves_flags));
    }
    to
}

#[no_mangle]
unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let mut i = 0;
    while i + 8 <= n {
        let (x, y) = (a.add(i).cast::<u64>().read_unaligned(), b.add(i).cast::<u64>().read_unaligned());
        if x != y {
            return if x.swap_bytes() < y.swap_bytes() { -1 } else { 1 };
        }
        i += 8;
    }
    while i < n {
        let (x, y) = (*a.add(i), *b.add(i));
        if x != y {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

#[no_mangle]
unsafe extern "C" fn bcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    memcmp(a, b, n)
}

/// Rust's library mentions these two for undoing calls after a panic. Our programs end
/// instead (`panic = "abort"`), so nothing ever calls them.
#[no_mangle]
extern "C" fn _Unwind_Resume() -> ! {
    crate::exit(101)
}

#[no_mangle]
extern "C" fn rust_eh_personality() -> ! {
    crate::exit(101)
}
