//! Functions of a C library for the engine that are written in Rust (see `c/libc/vayra.h`).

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
    panic!("the script engine gave up")
}

/// The engine must not come to these; its memory is from the bridge.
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
