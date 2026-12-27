//! Modern VirtIO-GPU v2 2D framebuffer driver & adaptive UI renderer (`no_std`).
//!
//! Creates a `640x480` `B8G8R8X8_UNORM` scanout resource on QEMU's `virtio-gpu-device`,
//! draws either the **Phone (1-pane touch)** or **Laptop (3-pane multi-window)**
//! adaptive UI into the framebuffer, and flushes it to the host display!

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use crate::virtqueue::SplitVirtqueue;
use new_os_hal::ui::{AdaptiveLayout, LayoutMode};

pub const FB_WIDTH: u32 = 1280;
pub const FB_HEIGHT: u32 = 720;
const FB_PIXELS: usize = (FB_WIDTH as usize) * (FB_HEIGHT as usize);
const RESOURCE_ID: u32 = 1;

const REG_DEVICE_FEATURES: usize = 0x010;
const REG_DEVICE_FEATURES_SEL: usize = 0x014;
const REG_DRIVER_FEATURES: usize = 0x020;
const REG_DRIVER_FEATURES_SEL: usize = 0x024;
const REG_QUEUE_SEL: usize = 0x030;
const REG_QUEUE_NUM_MAX: usize = 0x034;
const REG_QUEUE_NUM: usize = 0x038;
const REG_QUEUE_READY: usize = 0x044;
const REG_QUEUE_NOTIFY: usize = 0x050;
const REG_STATUS: usize = 0x070;
const REG_QUEUE_DESC_LOW: usize = 0x080;
const REG_QUEUE_DESC_HIGH: usize = 0x084;
const REG_QUEUE_AVAIL_LOW: usize = 0x090;
const REG_QUEUE_AVAIL_HIGH: usize = 0x094;
const REG_QUEUE_USED_LOW: usize = 0x0A0;
const REG_QUEUE_USED_HIGH: usize = 0x0A4;

const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESP_OK_NODATA: u32 = 0x1100;
const FORMAT_B8G8R8X8_UNORM: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct CtrlHeader {
    cmd_type: u32,
    flags: u32,
    fence_id: u64,
    ctx_id: u32,
    padding: u32,
}

impl CtrlHeader {
    const fn new(cmd_type: u32) -> Self {
        Self {
            cmd_type,
            flags: 0,
            fence_id: 0,
            ctx_id: 0,
            padding: 0,
        }
    }
}

#[repr(C)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct ResourceCreate2d {
    hdr: CtrlHeader,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct MemEntry {
    addr: u64,
    length: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceAttachBacking {
    hdr: CtrlHeader,
    resource_id: u32,
    nr_entries: u32,
    entry: MemEntry,
}

#[repr(C)]
struct SetScanout {
    hdr: CtrlHeader,
    r: Rect,
    scanout_id: u32,
    resource_id: u32,
}

#[repr(C)]
struct TransferToHost2d {
    hdr: CtrlHeader,
    r: Rect,
    offset: u64,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceFlush {
    hdr: CtrlHeader,
    r: Rect,
    resource_id: u32,
    padding: u32,
}

const GPU_QSIZE: usize = 8;
static mut GPU_CTRL_Q: SplitVirtqueue<GPU_QSIZE> = SplitVirtqueue::new();
static mut GPU_RESP: CtrlHeader = CtrlHeader::new(0);
static mut GPU_LAST_USED: u16 = 0;

#[repr(C, align(4096))]
struct Framebuffer {
    pixels: [u32; FB_PIXELS],
}

static mut FRAMEBUFFER: Framebuffer = Framebuffer {
    pixels: [0; FB_PIXELS],
};

// Saved background behind the 12x12 software mouse cursor for clean damage-tracked restore.
const CURSOR_SIZE: u32 = 12;
static mut CURSOR_UNDER: [u32; (CURSOR_SIZE * CURSOR_SIZE) as usize] =
    [0; (CURSOR_SIZE * CURSOR_SIZE) as usize];
static mut CURSOR_SAVED: Option<(u32, u32)> = None;

/// Flushes only the specified dirty rectangle to the host VirtIO-GPU display.
pub unsafe fn flush_rect(base: usize, x: u32, y: u32, w: u32, h: u32) -> bool {
    let x = x.min(FB_WIDTH);
    let y = y.min(FB_HEIGHT);
    let w = w.min(FB_WIDTH.saturating_sub(x));
    let h = h.min(FB_HEIGHT.saturating_sub(y));
    if w == 0 || h == 0 {
        return true;
    }
    // VirtIO-GPU requires `offset` to be the backing byte offset of `(x, y)`!
    let offset = ((y as u64) * (FB_WIDTH as u64) + (x as u64)) * 4;
    let xfer = TransferToHost2d {
        hdr: CtrlHeader::new(CMD_TRANSFER_TO_HOST_2D),
        r: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        offset,
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    if !send_cmd(base, &xfer) {
        return false;
    }
    let flush = ResourceFlush {
        hdr: CtrlHeader::new(CMD_RESOURCE_FLUSH),
        r: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    send_cmd(base, &flush)
}

/// Moves the software mouse cursor using damage-tracked partial rectangle updates.
///
/// # Safety
/// Must be called after `init_gpu_v2(base)` and `render_and_flush`.
pub unsafe fn update_cursor(base: usize, new_x: u32, new_y: u32, clicked: bool) {
    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    let saved = &mut *core::ptr::addr_of_mut!(CURSOR_UNDER);

    // 1. Restore pixels under previous cursor position.
    if let Some((ox, oy)) = CURSOR_SAVED {
        for dy in 0..CURSOR_SIZE {
            let py = oy + dy;
            if py >= FB_HEIGHT {
                break;
            }
            for dx in 0..CURSOR_SIZE {
                let px = ox + dx;
                if px >= FB_WIDTH {
                    break;
                }
                fb.pixels[(py as usize) * (FB_WIDTH as usize) + (px as usize)] =
                    saved[(dy * CURSOR_SIZE + dx) as usize];
            }
        }
        let _ = flush_rect(base, ox, oy, CURSOR_SIZE, CURSOR_SIZE);
    }

    // 2. Save pixels under new cursor position.
    let nx = new_x.min(FB_WIDTH.saturating_sub(1));
    let ny = new_y.min(FB_HEIGHT.saturating_sub(1));
    for dy in 0..CURSOR_SIZE {
        let py = ny + dy;
        if py >= FB_HEIGHT {
            break;
        }
        for dx in 0..CURSOR_SIZE {
            let px = nx + dx;
            if px >= FB_WIDTH {
                break;
            }
            saved[(dy * CURSOR_SIZE + dx) as usize] =
                fb.pixels[(py as usize) * (FB_WIDTH as usize) + (px as usize)];
        }
    }

    // 3. Draw crisp triangular pointer cursor (white normal, amber when clicked).
    let fill = if clicked { 0x00FB_BF24 } else { 0x00FF_FFFF };
    let border = 0x000F_172A;
    for dy in 0..CURSOR_SIZE {
        let py = ny + dy;
        if py >= FB_HEIGHT {
            break;
        }
        let span = (CURSOR_SIZE - dy).min(dy + 3).min(CURSOR_SIZE);
        for dx in 0..span {
            let px = nx + dx;
            if px >= FB_WIDTH {
                break;
            }
            let color = if dx == 0 || dy == 0 || dx + 1 == span {
                border
            } else {
                fill
            };
            fb.pixels[(py as usize) * (FB_WIDTH as usize) + (px as usize)] = color;
        }
    }
    CURSOR_SAVED = Some((nx, ny));
    let _ = flush_rect(base, nx, ny, CURSOR_SIZE, CURSOR_SIZE);
}

unsafe fn send_cmd<T>(base: usize, req: &T) -> bool {
    let q = &mut *core::ptr::addr_of_mut!(GPU_CTRL_Q);
    let resp = &mut *core::ptr::addr_of_mut!(GPU_RESP);
    resp.cmd_type = 0;

    q.desc[0].addr = req as *const T as u64;
    q.desc[0].len = core::mem::size_of::<T>() as u32;
    q.desc[0].flags = VIRTQ_DESC_F_NEXT;
    q.desc[0].next = 1;

    q.desc[1].addr = resp as *mut CtrlHeader as u64;
    q.desc[1].len = core::mem::size_of::<CtrlHeader>() as u32;
    q.desc[1].flags = VIRTQ_DESC_F_WRITE;
    q.desc[1].next = 0;

    let avail_idx = q.avail.idx;
    q.avail.ring[(avail_idx as usize) % GPU_QSIZE] = 0;
    fence(Ordering::Release);
    q.avail.idx = avail_idx.wrapping_add(1);
    fence(Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);

    if !crate::virtio::wait_used(base, &q.used.idx, GPU_LAST_USED) {
        return false;
    }
    GPU_LAST_USED = GPU_LAST_USED.wrapping_add(1);
    read_volatile(&resp.cmd_type as *const u32) == RESP_OK_NODATA
}

/// Initializes VirtIO-GPU v2 control queue and binds the `640x480` framebuffer scanout.
///
/// # Safety
/// `base` must point to a valid VirtIO-GPU MMIO v2 device mapped as Device-nGnRnE.
pub unsafe fn init_gpu_v2(base: usize) -> bool {
    write_volatile((base + REG_STATUS) as *mut u32, 0);
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    // Negotiate VIRTIO_F_VERSION_1 (bit 32).
    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 0);
    let _ = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 0);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, 0);

    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 1);
    let feat_hi = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 1);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, feat_hi & 1);

    status |= STATUS_FEATURES_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);
    if (read_volatile((base + REG_STATUS) as *const u32) & STATUS_FEATURES_OK) == 0 {
        return false;
    }

    // Configure controlq (queue 0).
    write_volatile((base + REG_QUEUE_SEL) as *mut u32, 0);
    if read_volatile((base + REG_QUEUE_NUM_MAX) as *const u32) < GPU_QSIZE as u32 {
        return false;
    }
    let q = &*core::ptr::addr_of!(GPU_CTRL_Q);
    write_volatile((base + REG_QUEUE_NUM) as *mut u32, GPU_QSIZE as u32);
    let desc = q.desc_addr();
    let avail = q.avail_addr();
    let used = q.used_addr();
    write_volatile((base + REG_QUEUE_DESC_LOW) as *mut u32, desc as u32);
    write_volatile((base + REG_QUEUE_DESC_HIGH) as *mut u32, (desc >> 32) as u32);
    write_volatile((base + REG_QUEUE_AVAIL_LOW) as *mut u32, avail as u32);
    write_volatile((base + REG_QUEUE_AVAIL_HIGH) as *mut u32, (avail >> 32) as u32);
    write_volatile((base + REG_QUEUE_USED_LOW) as *mut u32, used as u32);
    write_volatile((base + REG_QUEUE_USED_HIGH) as *mut u32, (used >> 32) as u32);
    write_volatile((base + REG_QUEUE_READY) as *mut u32, 1);

    status |= STATUS_DRIVER_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    let create = ResourceCreate2d {
        hdr: CtrlHeader::new(CMD_RESOURCE_CREATE_2D),
        resource_id: RESOURCE_ID,
        format: FORMAT_B8G8R8X8_UNORM,
        width: FB_WIDTH,
        height: FB_HEIGHT,
    };
    if !send_cmd(base, &create) {
        return false;
    }

    let fb_addr = core::ptr::addr_of!(FRAMEBUFFER) as u64;
    let attach = ResourceAttachBacking {
        hdr: CtrlHeader::new(CMD_RESOURCE_ATTACH_BACKING),
        resource_id: RESOURCE_ID,
        nr_entries: 1,
        entry: MemEntry {
            addr: fb_addr,
            length: (FB_PIXELS * 4) as u32,
            padding: 0,
        },
    };
    if !send_cmd(base, &attach) {
        return false;
    }

    let scanout = SetScanout {
        hdr: CtrlHeader::new(CMD_SET_SCANOUT),
        r: Rect {
            x: 0,
            y: 0,
            width: FB_WIDTH,
            height: FB_HEIGHT,
        },
        scanout_id: 0,
        resource_id: RESOURCE_ID,
    };
    send_cmd(base, &scanout)
}

/// Drops the saved cursor background so the next `update_cursor` captures fresh UI pixels.
pub unsafe fn reset_cursor_cache() {
    CURSOR_SAVED = None;
}

/// Draws a filled rectangle directly into the framebuffer.
pub unsafe fn draw_rect(x: u32, y: u32, w: u32, h: u32, color: u32) {
    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    let x_end = (x + w).min(FB_WIDTH);
    let y_end = (y + h).min(FB_HEIGHT);
    for py in y..y_end {
        let row = (py as usize) * (FB_WIDTH as usize);
        for px in x..x_end {
            fb.pixels[row + px as usize] = color;
        }
    }
}

/// Draws a thin 1-pixel border rectangle.
#[allow(dead_code)]
pub unsafe fn draw_border(x: u32, y: u32, w: u32, h: u32, color: u32) {
    draw_rect(x, y, w, 1, color);
    draw_rect(x, y + h.saturating_sub(1), w, 1, color);
    draw_rect(x, y, 1, h, color);
    draw_rect(x + w.saturating_sub(1), y, 1, h, color);
}

/// Fills a rectangle with a smooth vertical RGB gradient (`top_color` -> `bottom_color`).
pub unsafe fn fill_gradient_v(x: u32, y: u32, w: u32, h: u32, top: u32, bottom: u32) {
    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    let x_end = (x + w).min(FB_WIDTH);
    let y_end = (y + h).min(FB_HEIGHT);
    let denom = h.saturating_sub(1).max(1) as i32;

    let tr = ((top >> 16) & 0xFF) as i32;
    let tg = ((top >> 8) & 0xFF) as i32;
    let tb = (top & 0xFF) as i32;
    let br = ((bottom >> 16) & 0xFF) as i32;
    let bg = ((bottom >> 8) & 0xFF) as i32;
    let bb = (bottom & 0xFF) as i32;

    for py in y..y_end {
        let t = (py - y) as i32;
        let r = (tr + ((br - tr) * t) / denom) as u32;
        let g = (tg + ((bg - tg) * t) / denom) as u32;
        let b = (tb + ((bb - tb) * t) / denom) as u32;
        let color = (r << 16) | (g << 8) | b;
        let row = (py as usize) * (FB_WIDTH as usize);
        for px in x..x_end {
            fb.pixels[row + px as usize] = color;
        }
    }
}

/// Draws a filled rounded rectangle (radius clamped to half of `w`/`h`).
pub unsafe fn draw_round_rect(x: u32, y: u32, w: u32, h: u32, radius: u32, color: u32) {
    let r = radius.min(w / 2).min(h / 2);
    if r == 0 {
        draw_rect(x, y, w, h, color);
        return;
    }
    // Central cross rectangles.
    draw_rect(x + r, y, w - 2 * r, h, color);
    draw_rect(x, y + r, r, h - 2 * r, color);
    draw_rect(x + w - r, y + r, r, h - 2 * r, color);
    // Rounded corners using integer circle test.
    let rr = (r * r) as i32;
    for dy in 0..r {
        for dx in 0..r {
            let ox = (r - 1 - dx) as i32;
            let oy = (r - 1 - dy) as i32;
            if ox * ox + oy * oy <= rr {
                draw_rect(x + dx, y + dy, 1, 1, color);
                draw_rect(x + w - 1 - dx, y + dy, 1, 1, color);
                draw_rect(x + dx, y + h - 1 - dy, 1, 1, color);
                draw_rect(x + w - 1 - dx, y + h - 1 - dy, 1, 1, color);
            }
        }
    }
}

/// Alpha-blends `fg` over existing framebuffer pixel at `(px, py)` (`alpha`: 0..=255).
#[inline]
unsafe fn blend_pixel(px: u32, py: u32, fg: u32, alpha: u32) {
    if px >= FB_WIDTH || py >= FB_HEIGHT {
        return;
    }
    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    let idx = (py as usize) * (FB_WIDTH as usize) + (px as usize);
    let bg = fb.pixels[idx];
    let inv = 255 - alpha;
    let r = ((((fg >> 16) & 0xFF) * alpha + ((bg >> 16) & 0xFF) * inv) >> 8) & 0xFF;
    let g = ((((fg >> 8) & 0xFF) * alpha + ((bg >> 8) & 0xFF) * inv) >> 8) & 0xFF;
    let b = (((fg & 0xFF) * alpha + (bg & 0xFF) * inv) >> 8) & 0xFF;
    fb.pixels[idx] = (r << 16) | (g << 8) | b;
}

/// Draws a translucent rounded rectangle with alpha blending (real frosted glass look).
pub unsafe fn draw_round_rect_alpha(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    radius: u32,
    color: u32,
    alpha: u32,
) {
    let r = radius.min(w / 2).min(h / 2) as i32;
    let rr = r * r;
    let x_end = (x + w).min(FB_WIDTH);
    let y_end = (y + h).min(FB_HEIGHT);
    for py in y..y_end {
        for px in x..x_end {
            let lx = (px - x) as i32;
            let ly = (py - y) as i32;
            let rx = (x_end - 1 - px) as i32;
            let ry = (y_end - 1 - py) as i32;
            let inside = if lx < r && ly < r {
                (r - 1 - lx).pow(2) + (r - 1 - ly).pow(2) <= rr
            } else if rx < r && ly < r {
                (r - 1 - rx).pow(2) + (r - 1 - ly).pow(2) <= rr
            } else if lx < r && ry < r {
                (r - 1 - lx).pow(2) + (r - 1 - ry).pow(2) <= rr
            } else if rx < r && ry < r {
                (r - 1 - rx).pow(2) + (r - 1 - ry).pow(2) <= rr
            } else {
                true
            };
            if inside {
                blend_pixel(px, py, color, alpha);
            }
        }
    }
}

/// Draws a smooth aurora-glow wallpaper combining a base gradient with two soft radial glows.
pub unsafe fn fill_aurora_wallpaper(
    top: u32,
    bot: u32,
    glow1: u32,
    glow2: u32,
) {
    fill_gradient_v(0, 0, FB_WIDTH, FB_HEIGHT, top, bot);
    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    let g1r = ((glow1 >> 16) & 0xFF) as i32;
    let g1g = ((glow1 >> 8) & 0xFF) as i32;
    let g1b = (glow1 & 0xFF) as i32;
    let g2r = ((glow2 >> 16) & 0xFF) as i32;
    let g2g = ((glow2 >> 8) & 0xFF) as i32;
    let g2b = (glow2 & 0xFF) as i32;

    // Two wide ambient aurora orbs scaled for 1280x720 HD wallpaper.
    let rad1: i32 = 460 * 460;
    let rad2: i32 = 480 * 480;
    for py in 0..FB_HEIGHT {
        let dy1 = py as i32 - 140;
        let dy2 = py as i32 - 580;
        let row = (py as usize) * (FB_WIDTH as usize);
        for px in 0..FB_WIDTH {
            let dx1 = px as i32 - 220;
            let dx2 = px as i32 - 1040;
            let d1 = dx1 * dx1 + dy1 * dy1;
            let d2 = dx2 * dx2 + dy2 * dy2;
            let mut bg = fb.pixels[row + px as usize];
            let mut r = ((bg >> 16) & 0xFF) as i32;
            let mut g = ((bg >> 8) & 0xFF) as i32;
            let mut b = (bg & 0xFF) as i32;
            if d1 < rad1 {
                let a = ((rad1 - d1) * 90) / rad1;
                r = (r * (255 - a) + g1r * a) >> 8;
                g = (g * (255 - a) + g1g * a) >> 8;
                b = (b * (255 - a) + g1b * a) >> 8;
            }
            if d2 < rad2 {
                let a = ((rad2 - d2) * 85) / rad2;
                r = (r * (255 - a) + g2r * a) >> 8;
                g = (g * (255 - a) + g2g * a) >> 8;
                b = (b * (255 - a) + g2b * a) >> 8;
            }
            bg = ((r.clamp(0, 255) as u32) << 16)
                | ((g.clamp(0, 255) as u32) << 8)
                | (b.clamp(0, 255) as u32);
            fb.pixels[row + px as usize] = bg;
        }
    }
}

/// Draws a thin specular top-edge glass highlight along a rounded window/bar.
pub unsafe fn draw_specular_top(x: u32, y: u32, w: u32, inset: u32, color: u32, alpha: u32) {
    let start = x + inset;
    let end = (x + w).saturating_sub(inset);
    for px in start..end {
        blend_pixel(px, y, color, alpha);
    }
}

/// Draws a smooth rounded 1px border (no sharp square corner pokes!).
pub unsafe fn draw_round_border(x: u32, y: u32, w: u32, h: u32, radius: u32, color: u32, alpha: u32) {
    let r = radius.min(w / 2).min(h / 2) as i32;
    let outer_rr = r * r;
    let inner_r = (r - 1).max(0);
    let inner_rr = inner_r * inner_r;
    let x_end = (x + w).min(FB_WIDTH);
    let y_end = (y + h).min(FB_HEIGHT);
    for py in y..y_end {
        for px in x..x_end {
            let lx = (px - x) as i32;
            let ly = (py - y) as i32;
            let rx = (x_end - 1 - px) as i32;
            let ry = (y_end - 1 - py) as i32;
            let in_corner = (lx < r && ly < r)
                || (rx < r && ly < r)
                || (lx < r && ry < r)
                || (rx < r && ry < r);
            if in_corner {
                let dx = if lx < r { r - 1 - lx } else { r - 1 - rx };
                let dy = if ly < r { r - 1 - ly } else { r - 1 - ry };
                let d2 = dx * dx + dy * dy;
                if d2 <= outer_rr && d2 > inner_rr {
                    blend_pixel(px, py, color, alpha);
                }
            } else if px == x || px + 1 == x_end || py == y || py + 1 == y_end {
                blend_pixel(px, py, color, alpha);
            }
        }
    }
}

/// Draws a smooth full-height vertical gradient clipped inside a rounded squircle.
pub unsafe fn draw_round_rect_gradient(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    radius: u32,
    top: u32,
    bottom: u32,
) {
    let r = radius.min(w / 2).min(h / 2) as i32;
    let rr = r * r;
    let x_end = (x + w).min(FB_WIDTH);
    let y_end = (y + h).min(FB_HEIGHT);
    let denom = h.saturating_sub(1).max(1) as i32;

    let tr = ((top >> 16) & 0xFF) as i32;
    let tg = ((top >> 8) & 0xFF) as i32;
    let tb = (top & 0xFF) as i32;
    let br = ((bottom >> 16) & 0xFF) as i32;
    let bg = ((bottom >> 8) & 0xFF) as i32;
    let bb = (bottom & 0xFF) as i32;

    let fb = &mut *core::ptr::addr_of_mut!(FRAMEBUFFER);
    for py in y..y_end {
        let t = (py - y) as i32;
        let cr = (tr + ((br - tr) * t) / denom) as u32;
        let cg = (tg + ((bg - tg) * t) / denom) as u32;
        let cb = (tb + ((bb - tb) * t) / denom) as u32;
        let color = (cr << 16) | (cg << 8) | cb;
        let row = (py as usize) * (FB_WIDTH as usize);
        for px in x..x_end {
            let lx = (px - x) as i32;
            let ly = (py - y) as i32;
            let rx = (x_end - 1 - px) as i32;
            let ry = (y_end - 1 - py) as i32;
            let inside = if lx < r && ly < r {
                (r - 1 - lx).pow(2) + (r - 1 - ly).pow(2) <= rr
            } else if rx < r && ly < r {
                (r - 1 - rx).pow(2) + (r - 1 - ly).pow(2) <= rr
            } else if lx < r && ry < r {
                (r - 1 - lx).pow(2) + (r - 1 - ry).pow(2) <= rr
            } else if rx < r && ry < r {
                (r - 1 - rx).pow(2) + (r - 1 - ry).pow(2) <= rr
            } else {
                true
            };
            if inside {
                fb.pixels[row + px as usize] = color;
            }
        }
    }
}

/// Draws an **SDF anti-aliased** filled circle centered at `(cx, cy)`.
pub unsafe fn draw_circle(cx: i32, cy: i32, r: i32, color: u32) {
    let pad = r + 1;
    let r_f = r as f32;
    for dy in -pad..=pad {
        for dx in -pad..=pad {
            let px = cx + dx;
            let py = cy + dy;
            if px < 0 || py < 0 || (px as u32) >= FB_WIDTH || (py as u32) >= FB_HEIGHT {
                continue;
            }
            let d = (dx * dx + dy * dy) as f32;
            let dist = fast_sqrt(d) - r_f;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            let a = (cov * 255.0) as u32;
            if a > 0 {
                blend_pixel(px as u32, py as u32, color, a);
            }
        }
    }
}

/// Fast Newton-Raphson sqrt for `no_std` SDF anti-aliasing.
#[inline]
fn fast_sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = x;
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g
}

/// Draws **true 8-bit anti-aliased** TrueType text from the pre-baked `aa_font` atlas.
/// `scale == 1` uses crisp 14px UI font; `scale >= 2` uses 22px Medium heading font.
pub unsafe fn draw_text(x: u32, y: u32, text: &str, color: u32, scale: u32) {
    let (glyphs, atlas) = if scale >= 2 {
        (&crate::aa_font::HD_GLYPHS, &crate::aa_font::HD_ATLAS[..])
    } else {
        (&crate::aa_font::UI_GLYPHS, &crate::aa_font::UI_ATLAS[..])
    };
    let mut cx = x;
    for &b in text.as_bytes() {
        let code = if (32..=126).contains(&b) {
            (b - 32) as usize
        } else {
            0
        };
        let g = glyphs[code];
        for ry in 0..g.h {
            let py = y + ry;
            if py >= FB_HEIGHT {
                break;
            }
            for rx in 0..g.w {
                let a = atlas[g.offset + (ry * g.w + rx) as usize] as u32;
                if a > 0 {
                    blend_pixel(cx + rx, py, color, a);
                }
            }
        }
        cx = cx.saturating_add(g.adv);
    }
}

/// Cell size of [`draw_mono`].
pub const MONO_W: u32 = 9;
pub const MONO_H: u32 = 18;
/// Coverage of ASCII 32..127, one byte per pixel. Rendered from DejaVu Sans Mono, which
/// is free to use and redistribute (Bitstream Vera license).
static MONO_FONT: &[u8; 95 * (MONO_W * MONO_H) as usize] = include_bytes!("mono_font.bin");

/// Draws monospaced text for the Terminal. Bytes outside ASCII show as `?`.
pub unsafe fn draw_mono(x: u32, y: u32, text: &[u8], color: u32) {
    let size = (MONO_W * MONO_H) as usize;
    for (i, &b) in text.iter().enumerate() {
        let index = if (32..127).contains(&b) { b } else { b'?' } as usize - 32;
        let left = x + i as u32 * MONO_W;
        for (n, &a) in MONO_FONT[index * size..][..size].iter().enumerate() {
            if a > 0 {
                let n = n as u32;
                blend_pixel(left + n % MONO_W, y + n / MONO_W, color, a as u32);
            }
        }
    }
}

/// Measures pixel width of a string rendered by `draw_text`.
pub fn text_width(text: &str, scale: u32) -> u32 {
    let glyphs = if scale >= 2 {
        &crate::aa_font::HD_GLYPHS
    } else {
        &crate::aa_font::UI_GLYPHS
    };
    let mut w = 0u32;
    for &b in text.as_bytes() {
        let code = if (32..=126).contains(&b) {
            (b - 32) as usize
        } else {
            0
        };
        w = w.saturating_add(glyphs[code].adv);
    }
    w
}

/// Renders the adaptive Phone or Laptop UI into the framebuffer and flushes to display.
///
/// # Safety
/// Must be called after `init_gpu_v2(base)` succeeds.
pub unsafe fn render_and_flush(base: usize, layout: AdaptiveLayout) -> bool {
    // Dark slate background (`0x00101828`)
    draw_rect(0, 0, FB_WIDTH, FB_HEIGHT, 0x0010_1828);

    match layout.mode {
        LayoutMode::SingleTaskTouch => {
            // Centered mobile frame + bottom touch nav bar + single content card.
            draw_rect(190, 20, 260, 440, 0x001E_293B);
            draw_rect(206, 40, 228, 340, 0x0038_BDF8); // Active content pane
            draw_rect(206, 396, 228, 48, 0x000F_172A); // Bottom touch nav bar
        }
        LayoutMode::SplitPane => {
            draw_rect(16, 16, 120, 448, 0x001E_293B); // Side rail
            draw_rect(152, 16, 472, 448, 0x0038_BDF8); // Content pane
        }
        LayoutMode::MultiWindow => {
            // Top bar + 3-pane desktop workspace (Nav | Content | AI Inspector).
            draw_rect(0, 0, FB_WIDTH, 36, 0x000F_172A); // Top menu/tab bar
            draw_rect(12, 48, 128, 420, 0x001E_293B); // Pane 1: Navigation
            draw_rect(152, 48, 312, 420, 0x0038_BDF8); // Pane 2: Content
            draw_rect(476, 48, 152, 420, 0x0063_66F1); // Pane 3: Inspector / AI
        }
    }

    let xfer = TransferToHost2d {
        hdr: CtrlHeader::new(CMD_TRANSFER_TO_HOST_2D),
        r: Rect {
            x: 0,
            y: 0,
            width: FB_WIDTH,
            height: FB_HEIGHT,
        },
        offset: 0,
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    if !send_cmd(base, &xfer) {
        return false;
    }

    let flush = ResourceFlush {
        hdr: CtrlHeader::new(CMD_RESOURCE_FLUSH),
        r: Rect {
            x: 0,
            y: 0,
            width: FB_WIDTH,
            height: FB_HEIGHT,
        },
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    send_cmd(base, &flush)
}
