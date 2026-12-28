//! What the screen shows from the start until the desktop is ready.

use crate::gfx::{kit, Canvas, Rect};
use crate::{env, time_ms, unmap, Cap};

/// The size of the drawing in the kit, and where its bar for the progress is.
const SIZE: (i32, i32) = (1920, 1080);
const BAR: Rect = Rect::new(840, 739, 240, 5);
const COLORS: [u32; 3] = [0x3B_82F6, 0x22_D3EE, 0xEC_4899];
/// Most pixels of the picture.
const MOST: usize = 1 << 20;

/// Shown for less, it would only flicker: starting can take less than 0.2 s.
const SHOWN_MS: u64 = 1000;

/// The desktop draws over it, so this must be dropped before that is started.
pub struct Splash {
    device: Cap,
    canvas: Canvas,
    pixels: *mut u8,
    bar: Rect,
    since: u64,
}

impl Splash {
    /// `None` without a screen, or if the picture cannot be shown.
    pub fn show() -> Option<Self> {
        let (device, framebuffer) = env::screen()?;
        let (w, h) = device.screen_size().ok()?;
        let (w, h) = (w as i32, h as i32);
        let picture = kit::picture("splash", MOST)?.covering(w as usize, h as usize);
        let (pixels, bytes) = framebuffer.map_raw(true).ok()?;
        let area = Rect::new(0, 0, w, h);
        if bytes < picture.len() * 4 {
            let _ = unsafe { unmap(pixels) };
            return None;
        }
        // The picture covers the screen, with its middle in the middle.
        let (up, down) = if w * SIZE.1 > h * SIZE.0 { (w, SIZE.0) } else { (h, SIZE.1) };
        let scale = |v: i32| v * up / down;
        let bar = Rect::new(
            w / 2 + scale(BAR.x - SIZE.0 / 2),
            h / 2 + scale(BAR.y - SIZE.1 / 2),
            scale(BAR.w),
            scale(BAR.h).max(3),
        );
        let mut canvas = unsafe { Canvas::new(pixels as *mut u32, area) };
        canvas.copy(area, |x, y, len| &picture[(y * w + x) as usize..][..len]);
        let _ = device.screen_flush(0, 0, w as u32, h as u32);
        Some(Self { device, canvas, pixels, bar, since: time_ms() })
    }

    /// Whether it was shown long enough.
    pub fn is_over(&self) -> bool {
        time_ms() >= self.since + SHOWN_MS
    }

    /// `done`: how much of the start is done, in percent. The bar does not go faster than
    /// it can be followed.
    pub fn progress(&mut self, done: i32) {
        let percent = done.min(((time_ms() - self.since) * 100 / SHOWN_MS).min(100) as i32);
        let (bar, radius) = (self.bar, self.bar.h / 2);
        let full = Rect { w: (bar.w * percent / 100).max(bar.h), ..bar };
        let half = full.w / 2;
        let right = Rect { x: full.x + half, w: full.w - half, ..full };
        self.canvas.round_across(full, radius, COLORS[0], COLORS[2]);
        // The middle color is in the middle: both halves again, without the round ends.
        let clip = self.canvas.set_clip(Rect { x: bar.x + radius, w: full.w - 2 * radius, ..bar });
        self.canvas.round_across(Rect { w: half, ..full }, 0, COLORS[0], COLORS[1]);
        self.canvas.round_across(right, 0, COLORS[1], COLORS[2]);
        self.canvas.set_clip(clip);
        let [x, y, w, h] = [bar.x, bar.y, bar.w, bar.h].map(|v| v as u32);
        let _ = self.device.screen_flush(x, y, w, h);
    }
}

impl Drop for Splash {
    fn drop(&mut self) {
        let _ = unsafe { unmap(self.pixels) };
    }
}
