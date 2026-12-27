//! QuickJS-ng behind an interface of texts (see `c/bridge.c`).

use alloc::alloc::{alloc, dealloc, Layout};
use alloc::boxed::Box;
use alloc::string::String;
use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

/// What the engine needs from the world.
pub trait Host {
    /// Answers `dom.js`; the numbers are those in `ask.rs`.
    fn ask(&mut self, what: i32, text: &str) -> Option<String>;
    /// Something in a script went wrong.
    fn error(&mut self, text: &str);
    fn random(&mut self, to: &mut [u8]);
    /// Since 1970, or since any moment.
    fn nanoseconds(&mut self, real: bool) -> i64;
    /// Minutes to add to the time to get UTC.
    fn zone(&mut self, ms: i64) -> i32;
    /// Whether the script that runs has had enough time.
    fn is_late(&mut self) -> bool;
}

/// The host is called while a script runs, and only then.
struct Shared {
    host: Box<dyn Host>,
}

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

extern "C" {
    fn vs_start(host: *mut c_void, memory: usize, stack: usize, dom: *const u8, len: usize) -> *mut Raw;
    fn vs_end(engine: *mut Raw);
    fn vs_tell(engine: *mut Raw, what: c_int, text: *const u8, len: usize, answer_len: *mut usize) -> *mut c_char;
}

pub struct Engine {
    raw: *mut Raw,
    shared: *mut Shared,
}

impl Engine {
    /// `dom` is a script; a zero has to follow its text. `None` if there is not enough
    /// memory or the script is wrong.
    pub fn new(host: Box<dyn Host>, memory: usize, stack: usize, dom: &str) -> Option<Self> {
        let source = dom.strip_suffix('\0').expect("ends with a zero");
        let shared = Box::into_raw(Box::new(Shared { host }));
        let raw = unsafe { vs_start(shared as *mut c_void, memory, stack, source.as_ptr(), source.len()) };
        let engine = Self { raw, shared };
        (!raw.is_null()).then_some(engine)
    }

    pub fn tell(&mut self, what: i32, text: &str) -> Option<String> {
        let mut len = 0;
        unsafe {
            let answer = vs_tell(self.raw, what, text.as_ptr(), text.len(), &mut len);
            take(answer as *mut u8, len)
        }
    }

    pub fn host(&mut self) -> &mut dyn Host {
        // No script is running, so nobody else uses it.
        unsafe { &mut *(*self.shared).host }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            if !self.raw.is_null() {
                vs_end(self.raw);
            }
            drop(Box::from_raw(self.shared));
        }
    }
}

fn layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.max(1), 16).ok()
}

#[no_mangle]
unsafe extern "C" fn vs_alloc(size: usize) -> *mut u8 {
    layout(size).map_or(null_mut(), |l| alloc(l))
}

#[no_mangle]
unsafe extern "C" fn vs_dealloc(p: *mut u8, size: usize) {
    if let Some(l) = layout(size) {
        dealloc(p, l);
    }
}

unsafe fn take(p: *mut u8, len: usize) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let text = String::from_utf8_lossy(core::slice::from_raw_parts(p, len)).into_owned();
    vs_dealloc(p, len);
    Some(text)
}

unsafe fn host<'a>(host: *mut c_void) -> &'a mut dyn Host {
    &mut *(*(host as *mut Shared)).host
}

unsafe fn text<'a>(p: *const u8, len: usize) -> alloc::borrow::Cow<'a, str> {
    // Scripts can make text that is not valid.
    String::from_utf8_lossy(core::slice::from_raw_parts(p, len))
}

#[no_mangle]
unsafe extern "C" fn vs_ask(h: *mut c_void, what: c_int, p: *const u8, len: usize, answer_len: *mut usize) -> *mut u8 {
    let Some(answer) = host(h).ask(what, &text(p, len)) else { return null_mut() };
    let copy = vs_alloc(answer.len());
    if !copy.is_null() {
        core::ptr::copy_nonoverlapping(answer.as_ptr(), copy, answer.len());
        *answer_len = answer.len();
    }
    copy
}

#[no_mangle]
unsafe extern "C" fn vs_error(h: *mut c_void, p: *const u8, len: usize) {
    host(h).error(&text(p, len));
}

#[no_mangle]
unsafe extern "C" fn vs_random(h: *mut c_void, to: *mut u8, len: usize) -> c_int {
    host(h).random(core::slice::from_raw_parts_mut(to, len));
    0
}

#[no_mangle]
unsafe extern "C" fn vs_clock(h: *mut c_void, real: c_int) -> i64 {
    host(h).nanoseconds(real != 0)
}

#[no_mangle]
unsafe extern "C" fn vs_zone(h: *mut c_void, ms: i64) -> c_int {
    host(h).zone(ms)
}

#[no_mangle]
unsafe extern "C" fn vs_is_late(h: *mut c_void) -> c_int {
    host(h).is_late() as c_int
}
