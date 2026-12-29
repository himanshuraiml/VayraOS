//! The little C library for the C code in VayraOS: the functions that are written in Rust (see `c/vayra.h`).
#![no_std]

extern crate alloc;

use alloc::alloc::{alloc, dealloc, Layout};

use core::ffi::c_char;

macro_rules! math {
    ($($name:ident = $f:ident($($a:ident),+);)+) => {
        $(#[no_mangle] extern "C" fn $name($($a: f64),+) -> f64 { libm::$f($($a),+) })+
    };
}

math! {
    vs_acos = acos(x); vs_acosh = acosh(x); vs_asin = asin(x); vs_asinh = asinh(x); vs_atan = atan(x);
    vs_atanh = atanh(x); vs_cbrt = cbrt(x); vs_cos = cos(x); vs_cosh = cosh(x); vs_exp = exp(x);
    vs_expm1 = expm1(x); vs_log = log(x); vs_log10 = log10(x); vs_log1p = log1p(x); vs_log2 = log2(x);
    vs_sin = sin(x); vs_sinh = sinh(x); vs_tan = tan(x); vs_tanh = tanh(x); vs_atan2 = atan2(x, y);
    vs_fmod = fmod(x, y); vs_hypot = hypot(x, y); vs_pow = pow(x, y);
}

#[no_mangle]
extern "C" fn vs_scalbn(x: f64, n: i32) -> f64 {
    libm::scalbn(x, n)
}

#[no_mangle]
unsafe extern "C" fn vs_frexp(x: f64, exponent: *mut i32) -> f64 {
    let (x, e) = libm::frexp(x);
    *exponent = e;
    x
}

#[no_mangle]
unsafe extern "C" fn vs_modf(x: f64, whole: *mut f64) -> f64 {
    let (part, w) = libm::modf(x);
    *whole = w;
    part
}

/// Only for text that looks like a number of JSON, and without `end`.
#[no_mangle]
unsafe extern "C" fn vs_strtod(text: *const c_char, _end: *mut *mut c_char) -> f64 {
    let mut len = 0;
    while matches!(*text.add(len) as u8, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
        len += 1;
    }
    let text = core::slice::from_raw_parts(text as *const u8, len);
    core::str::from_utf8(text).ok().and_then(|t| t.parse().ok()).unwrap_or(f64::NAN)
}

#[no_mangle]
extern "C" fn vs_abort() -> ! {
    panic!("the C code gave up")
}

/// Before each piece of memory stands its size.
const HEAD: usize = 16;

fn layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.checked_add(HEAD)?, HEAD).ok()
}

#[no_mangle]
unsafe extern "C" fn vs_malloc(size: usize) -> *mut u8 {
    let Some(layout) = layout(size) else { return core::ptr::null_mut() };
    let start = alloc(layout);
    if start.is_null() {
        return start;
    }
    (start as *mut usize).write(size);
    start.add(HEAD)
}

#[no_mangle]
unsafe extern "C" fn vs_calloc(count: usize, size: usize) -> *mut u8 {
    let Some(size) = count.checked_mul(size) else { return core::ptr::null_mut() };
    let to = vs_malloc(size);
    if !to.is_null() {
        to.write_bytes(0, size);
    }
    to
}

#[no_mangle]
unsafe extern "C" fn vs_realloc(old: *mut u8, size: usize) -> *mut u8 {
    let new = vs_malloc(size);
    if !old.is_null() && !new.is_null() {
        let had = (old.sub(HEAD) as *const usize).read();
        new.copy_from_nonoverlapping(old, had.min(size));
        vs_free(old);
    }
    new
}

#[no_mangle]
unsafe extern "C" fn vs_free(at: *mut u8) {
    if !at.is_null() {
        let start = at.sub(HEAD);
        dealloc(start, layout((start as *const usize).read()).unwrap());
    }
}

/// QuickJS must not come to these; its memory is from its bridge.
#[no_mangle]
extern "C" fn vs_no_malloc(_: usize) -> *mut u8 {
    core::ptr::null_mut()
}

#[no_mangle]
extern "C" fn vs_no_calloc(_: usize, _: usize) -> *mut u8 {
    core::ptr::null_mut()
}

#[no_mangle]
extern "C" fn vs_no_realloc(_: *mut u8, _: usize) -> *mut u8 {
    core::ptr::null_mut()
}

#[no_mangle]
extern "C" fn vs_no_free(_: *mut u8) {}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;
    use super::*;

    #[test]
    fn memory_keeps_what_is_in_it_when_it_grows() {
        unsafe {
            let a = vs_calloc(3, 5);
            assert_eq!(core::slice::from_raw_parts(a, 15), [0; 15]);
            a.write_bytes(7, 15);
            let b = vs_realloc(a, 100_000);
            assert_eq!(core::slice::from_raw_parts(b, 15), [7; 15]);
            let c = vs_realloc(b, 4);
            assert_eq!(core::slice::from_raw_parts(c, 4), [7; 4]);
            assert_eq!(c as usize % 16, 0);
            vs_free(c);
            vs_free(core::ptr::null_mut());
            assert!(vs_malloc(usize::MAX - 3).is_null());
            assert!(vs_calloc(usize::MAX / 2, 3).is_null());
        }
    }

    extern "C" {
        fn vs_qsort(all: *mut core::ffi::c_void, count: usize, size: usize, compare: extern "C" fn(&u32, &u32) -> i32);
    }

    extern "C" fn compare(a: &u32, b: &u32) -> i32 {
        a.cmp(b) as i32
    }

    #[test]
    fn sorting_puts_everything_in_order() {
        for count in 0..70u32 {
            let mut all: Vec<u32> = (0..count).map(|i| i.wrapping_mul(2654435761) >> 27).collect();
            let mut right = all.clone();
            right.sort();
            unsafe { vs_qsort(all.as_mut_ptr().cast(), all.len(), 4, compare) };
            assert_eq!(all, right);
        }
    }
}
