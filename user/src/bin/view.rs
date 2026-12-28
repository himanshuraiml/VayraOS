//! Pictures: shows PNG, JPEG and BMP files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::{self, file_name, full_path, join, Kind};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pictures::{self, Picture};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Event, Ui};
use vayra_user::*;

entry!(main);

const STEP: f64 = 1.25;
const LARGEST: f64 = 16.0;
const SMALLEST: f64 = 0.02;
/// For each pixel while a picture is unpacked, turned and shown.
const BYTES_PER_PIXEL: u64 = 16;

struct View {
    path: String,
    /// The other pictures in the folder, in order, with this one.
    all: Vec<String>,
    picture: Option<Picture>,
    /// The picture at the size it is shown, if that is smaller.
    small: Option<Picture>,
    loading: Option<(String, JoinHandle<Result<Picture, String>>)>,
    message: String,
    /// Screen pixels for each pixel. `None`: so that all of it can be seen.
    zoom: Option<f64>,
    /// The point of the picture in the middle of the window.
    center: (f64, f64),
    /// Where the mouse was while it moves the picture.
    held: Option<(i32, i32)>,
}

fn main(_: u64) -> u32 {
    let mut app = View {
        path: String::new(),
        all: Vec::new(),
        picture: None,
        small: None,
        loading: None,
        message: "Open a picture from Files".into(),
        zoom: None,
        center: (0.0, 0.0),
        held: None,
    };
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let folder = &path[..path.rfind('/').unwrap_or(0).max(1)];
        // Without the right to look into the folder, there is just this one.
        let entries = files::list(folder).unwrap_or_default().into_iter();
        let shown = entries.filter(|e| e.stat.kind == Kind::File && pictures::is_picture(&e.name));
        app.all = shown.map(|e| join(folder, &e.name)).collect();
        app.all.sort_by_key(|p| p.to_lowercase());
        app.show(path);
    }
    ui::run("view", (760, 560), None, &mut app)
}

fn load(path: &str) -> Result<Picture, String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    let free = free_memory();
    if size > free / 4 {
        return Err("This picture is too large for the free memory".into());
    }
    let data = files::read_all(path).map_err(|e| format!("{e}"))?;
    let most = (free - size) / BYTES_PER_PIXEL;
    match pictures::decode(&data, most as usize) {
        Some(Some(picture)) => Ok(picture),
        Some(None) => Err("This picture is damaged or too large".into()),
        None => Err("This is not a PNG, JPEG or BMP picture".into()),
    }
}

impl View {
    fn show(&mut self, path: String) {
        self.path = path;
        // First, to have the memory for the next one.
        (self.picture, self.small, self.zoom) = (None, None, None);
        self.message = "Loading ...".into();
        self.load();
    }

    /// One at a time: another one starts when the last has ended.
    fn load(&mut self) {
        if self.loading.is_some() {
            return;
        }
        let path = self.path.clone();
        match thread::spawn(move || load(&path)) {
            Ok(thread) => self.loading = Some((self.path.clone(), thread)),
            Err(_) => self.message = "Not enough memory".into(),
        }
    }

    fn look_after_loading(&mut self) {
        let Some((path, thread)) = self.loading.take_if(|l| l.1.is_finished()) else { return };
        let result = thread.join();
        if path != self.path {
            return self.load();
        }
        match result {
            Ok(picture) => {
                self.center = (picture.w as f64 / 2.0, picture.h as f64 / 2.0);
                self.picture = Some(picture);
            }
            Err(e) => self.message = e,
        }
    }

    fn at(&self) -> Option<usize> {
        self.all.iter().position(|p| *p == self.path)
    }

    /// The picture before or after this one.
    fn other(&self, by: isize) -> Option<&String> {
        self.all.get(self.at()?.checked_add_signed(by)?)
    }

    fn go(&mut self, by: isize) {
        if let Some(path) = self.other(by).cloned() {
            self.show(path);
        }
    }

    fn turn(&mut self) {
        if let Some(p) = &self.picture {
            self.center = (p.h as f64 - self.center.1, self.center.0);
            self.picture = Some(p.right());
            self.small = None;
        }
    }

    fn scale(&self, area: Rect) -> f64 {
        let Some(p) = &self.picture else { return 1.0 };
        self.zoom.unwrap_or_else(|| (area.w as f64 / p.w as f64).min(area.h as f64 / p.h as f64).min(1.0))
    }

    fn zoom_by(&mut self, factor: f64, area: Rect) {
        let now = self.scale(area);
        let mut to = (now * factor).clamp(SMALLEST.min(now), LARGEST);
        // The real size is never missed by a little.
        if (now < 0.99 && to > 0.99 || now > 1.01 && to < 1.01) && factor != 1.0 {
            to = 1.0;
        }
        self.zoom = Some(to);
    }

    fn buttons(&mut self, ui: &mut Ui, area: &mut Rect) -> Option<usize> {
        let some = self.picture.is_some();
        ui.toolbar(
            area,
            &[
                ("<", self.other(-1).is_some()),
                (">", self.other(1).is_some()),
                ("-", some),
                ("+", some),
                ("Fit", some),
                ("100%", some),
                ("Rotate", some),
            ],
        )
    }

    fn keys(&mut self, k: ui::Key) -> Option<usize> {
        match (k.code, k.typed()) {
            (key::LEFT | key::PAGE_UP, _) => Some(0),
            (key::RIGHT | key::PAGE_DOWN, _) => Some(1),
            (_, Some('-')) => Some(2),
            (_, Some('+' | '=')) => Some(3),
            (_, Some('0')) => Some(4),
            (_, Some('1')) => Some(5),
            (_, Some('r' | 'R')) => Some(6),
            _ => None,
        }
    }

    fn mouse(&mut self, ui: &Ui, area: Rect) {
        match ui.event {
            Event::Down { x, y, clicks } if area.contains(x, y) => {
                self.held = Some((x, y));
                if clicks == 2 {
                    let whole = self.zoom.is_none() && self.scale(area) < 1.0;
                    self.zoom = whole.then_some(1.0);
                }
            }
            Event::Drag { x, y } => {
                let scale = self.scale(area);
                if let Some((ox, oy)) = self.held.replace((x, y)) {
                    self.center.0 -= (x - ox) as f64 / scale;
                    self.center.1 -= (y - oy) as f64 / scale;
                } else {
                    self.held = None; // Began outside.
                }
            }
            Event::Up => self.held = None,
            Event::Wheel(steps) => {
                for _ in 0..steps.unsigned_abs().min(10) {
                    self.zoom_by(if steps < 0 { STEP } else { 1.0 / STEP }, area);
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, ui: &mut Ui, area: Rect) {
        let scale = self.scale(area);
        let Some(p) = &self.picture else { return };
        let long = |v: usize| ((v as f64 * scale + 0.5) as i32).max(1);
        let (w, h) = (long(p.w), long(p.h));
        // No further than the edges; in the middle if there is room.
        let place = |center: &mut f64, size: usize, long: i32, start: i32, room: i32| {
            let half = room as f64 / 2.0 / scale;
            *center = if long <= room { size as f64 / 2.0 } else { center.clamp(half, size as f64 - half) };
            start + room / 2 - (*center * scale) as i32
        };
        let x = place(&mut self.center.0, p.w, w, area.x, area.w);
        let y = place(&mut self.center.1, p.h, h, area.y, area.h);
        let shrunk = (w as usize, h as usize);
        if scale >= 1.0 {
            self.small = None;
        } else if self.small.as_ref().is_none_or(|s| (s.w, s.h) != shrunk) {
            self.small = None;
            self.small = Some(p.shrunk(shrunk.0.min(p.w), shrunk.1.min(p.h)));
        }
        let shown = self.small.as_ref().unwrap_or(p);
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(area.intersect(clip));
        ui.canvas.picture(Rect::new(x, y, w, h), &shown.pixels, shown.w as i32, shown.h as i32);
        ui.canvas.set_clip(clip);
    }
}

impl App for View {
    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_loading();
        let mut area = ui.area;
        let pressed = self.buttons(ui, &mut area);
        let foot = area.cut_bottom(28);
        if self.picture.is_some() {
            self.mouse(ui, area);
        }
        match pressed.or_else(|| ui.key().and_then(|k| self.keys(k))) {
            Some(0) => self.go(-1),
            Some(1) => self.go(1),
            Some(2) => self.zoom_by(1.0 / STEP, area),
            Some(3) => self.zoom_by(STEP, area),
            Some(4) => self.zoom = None,
            Some(5) => self.zoom = Some(1.0),
            Some(6) => self.turn(),
            _ => {}
        }
        if pressed.is_some() || ui.key().is_some() {
            ui.wake_in(0); // The buttons may be other ones now.
        }
        let t = ui.theme;
        ui.canvas.fill(area, t.sidebar);
        let scale = self.scale(area);
        let larger = |size: usize, room: i32| size as f64 * scale > room as f64;
        if self.picture.as_ref().is_some_and(|p| larger(p.w, area.w) || larger(p.h, area.h)) {
            ui.cursor(area, windows::Cursor::Grab);
        }
        self.draw(ui, area);
        let mut line = foot.inset(4);
        line = Rect::new(line.x + 8, line.y, line.w - 16, line.h);
        if let Some(p) = &self.picture {
            let place = self.at().filter(|_| self.all.len() > 1);
            let place = place.map_or(String::new(), |i| format!("{} of {}   ", i + 1, self.all.len()));
            let percent = (self.scale(area) * 100.0 + 0.5) as i32;
            let text = format!("{place}{} x {}   {percent}%", p.w, p.h);
            ui.canvas.label(line, &text, Font::Ui, t.muted);
        } else {
            ui.canvas.centered(area, &self.message, Font::Ui, t.muted);
        }
        if !self.path.is_empty() {
            ui.set_title(file_name(&self.path));
        }
        if self.loading.is_some() {
            ui.wake_in(30);
        }
    }
}
