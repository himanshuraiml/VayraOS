//! The screen of a PC, as the firmware has set it up. Programs draw into memory; changed
//! parts are copied to the screen.

use core::sync::atomic::{AtomicPtr, Ordering};

use new_os_hal::boot::Screen;
use new_os_hal::frames::PAGE_SIZE;

use super::mmu;
use crate::kalloc::FRAMES;

/// Windows must fit into one shared memory object.
const MAX_BYTES: usize = new_os_abi::syscall::MAX_SHARED as usize;

pub struct Display {
    screen: Screen,
    pub width: u32,
    pub height: u32,
    /// Physical address of the pixels that programs draw.
    pub pixels: usize,
}

impl Display {
    pub fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// `None` if there is no screen, or no room for its picture.
pub fn init(screen: &Screen) -> Option<Display> {
    let (width, height) = (screen.width, screen.height);
    let sizes = 1..=8192;
    let bytes = width as usize * height as usize * 4;
    if screen.address == 0 || !sizes.contains(&width) || !sizes.contains(&height) || screen.stride < width || bytes > MAX_BYTES {
        return None;
    }
    if !mmu::map_screen(screen.address as usize, screen.stride as usize * height as usize * 4) {
        return None;
    }
    SCREEN.store(alloc::boxed::Box::into_raw(alloc::boxed::Box::new(*screen)), Ordering::Release);
    let pages = bytes.div_ceil(PAGE_SIZE);
    let pixels = FRAMES.lock().alloc_contiguous(pages)?;
    unsafe { core::ptr::write_bytes(pixels as *mut u8, 0, pages * PAGE_SIZE) };
    let display = Display { screen: *screen, width, height, pixels };
    flush(&display, (0, 0, width, height));
    Some(display)
}

/// Kept for [`report`].
static SCREEN: AtomicPtr<Screen> = AtomicPtr::new(core::ptr::null_mut());

const LETTER: (usize, usize) = (9, 18);
/// How much of each pixel of the letters from 32 to 126 is covered.
static LETTERS: &[u8; 95 * LETTER.0 * LETTER.1] = include_bytes!("../../../../user/src/gfx/mono_font.bin");
const MARGIN: usize = 48;
const LINE: usize = 24;

/// Writes directly on the screen, one line below the other.
struct Paper<'a> {
    screen: &'a Screen,
    x: usize,
    y: usize,
}

impl Paper<'_> {
    fn set(&self, x: usize, y: usize, gray: u8) {
        let color = u32::from_le_bytes([gray.max(0x2A), gray.max(0x17), gray.max(0x0F), 0]);
        let color = if self.screen.red_first == 0 { color } else { color.swap_bytes() >> 8 };
        if x < self.screen.width as usize && y < self.screen.height as usize {
            let at = self.screen.address as usize + (y * self.screen.stride as usize + x) * 4;
            unsafe { (at as *mut u32).write_volatile(color) };
        }
    }
}

impl core::fmt::Write for Paper<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if b == b'\n' || self.x + LETTER.0 + MARGIN > self.screen.width as usize {
                (self.x, self.y) = (MARGIN, self.y + LINE);
            }
            let Some(n) = b.checked_sub(b' ').filter(|n| *n < 95) else { continue };
            let size = LETTER.0 * LETTER.1;
            for (i, gray) in LETTERS[n as usize * size..][..size].iter().enumerate() {
                self.set(self.x + i % LETTER.0, self.y + i / LETTER.0, *gray);
            }
            self.x += LETTER.0;
        }
        Ok(())
    }
}

/// Tells the user that the kernel has stopped, whatever the desktop was showing. Needs no
/// memory and no locks.
pub fn report(what: core::fmt::Arguments) {
    let Some(screen) = (unsafe { SCREEN.load(Ordering::Acquire).as_ref() }) else { return };
    let mut paper = Paper { screen, x: MARGIN, y: MARGIN };
    for y in 0..screen.height as usize {
        (0..screen.width as usize).for_each(|x| paper.set(x, y, 0));
    }
    let _ = core::fmt::Write::write_fmt(&mut paper, format_args!(
        "VayraOS has stopped because of a mistake in the system.\n\n\
        What was saved is safe. Hold the power button for ten seconds to turn the computer off,\n\
        then turn it on again. A photo of this page helps to find the mistake:\n\n{what}\n\nVersion {}\n",
        option_env!("VAYRA_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))));
}

/// Copies one part of the picture to the screen.
pub fn flush(d: &Display, (x, y, w, h): (u32, u32, u32, u32)) -> bool {
    let (x, y) = (x.min(d.width), y.min(d.height));
    let (w, h) = (w.min(d.width - x) as usize, h.min(d.height - y));
    for line in y..y + h {
        let from = d.pixels + (line as usize * d.width as usize + x as usize) * 4;
        let to = d.screen.address as usize + (line as usize * d.screen.stride as usize + x as usize) * 4;
        unsafe {
            let (from, to) = (from as *const u32, to as *mut u32);
            if d.screen.red_first == 0 {
                core::ptr::copy_nonoverlapping(from, to, w);
            } else {
                for i in 0..w {
                    to.add(i).write_volatile(from.add(i).read().swap_bytes() >> 8);
                }
            }
        }
    }
    true
}
