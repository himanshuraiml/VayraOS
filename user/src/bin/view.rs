//! Pictures: shows, turns and crops pictures. What was changed is saved as a new PNG file; the
//! picture itself is never written to.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vayra_user::files::{self, file_name, full_path, join, Kind};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pictures::{self, gif::Gif, Picture};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Event, Ui};
use vayra_user::*;

entry!(main);

const STEP: f64 = 1.25;
const LARGEST: f64 = 16.0;
const SMALLEST: f64 = 0.02;
/// Drawings have no size of their own that counts: this many pixels wide.
const DRAWN: usize = 1600;
/// For each pixel while a picture is unpacked, turned and shown.
const BYTES_PER_PIXEL: u64 = 16;

type Film = Gif<Vec<u8>>;

struct View {
    path: String,
    /// The other pictures in the folder, in order, with this one.
    all: Vec<String>,
    picture: Option<Arc<Picture>>,
    /// If it moves: the rest of it, and when the next picture is due.
    film: Option<(Film, u64)>,
    /// It was turned or cropped and not saved since.
    changed: bool,
    saving: Option<JoinHandle<Result<String, String>>>,
    /// What came of the last saving.
    note: String,
    /// While it is cropped: two corners in the picture, once there are any.
    crop: Option<Option<[(f64, f64); 2]>>,
    /// The picture at the size it is shown, if that is smaller.
    small: Option<Picture>,
    loading: Option<(String, JoinHandle<Result<(Picture, Option<(Film, u64)>), String>>)>,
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
        film: None,
        changed: false,
        saving: None,
        note: String::new(),
        crop: None,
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

fn load(path: &str) -> Result<(Picture, Option<(Film, u64)>), String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    let free = free_memory();
    if size > free / 4 {
        return Err("This picture is too large for the free memory".into());
    }
    let data = files::read_all(path).map_err(|e| format!("{e}"))?;
    let most = (free - size) / BYTES_PER_PIXEL;
    if pictures::gif::is(&data) {
        let film = Gif::new(data, most as usize).and_then(|mut film| Some((film.next()?, film)));
        let (time, film) = film.ok_or("This picture is damaged or too large")?;
        let first = film.shown().clone().into();
        return Ok((first, Some((film, time_ms() + time as u64))));
    }
    match pictures::decode_for(&data, (DRAWN, 0), most as usize) {
        Some(Some((picture, _))) => Ok((picture, None)),
        Some(None) => Err("This picture is damaged or too large".into()),
        None => Err("This is not a picture that can be shown".into()),
    }
}

/// Saves next to the original, under a name that is free. Returns that name.
fn save(path: &str, picture: &Picture) -> Result<String, String> {
    let folder = &path[..path.rfind('/').unwrap_or(0).max(1)];
    let name = file_name(path);
    let name = name.rsplit_once('.').map_or(name, |(start, _)| start);
    let data = picture.to_png();
    let names = (1..1000).map(|i| if i == 1 { format!("{name} edited.png") } else { format!("{name} edited {i}.png") });
    for name in names {
        let path = join(folder, &name);
        if files::stat(&path).is_ok() {
            continue;
        }
        let written = files::create(&path).and_then(|()| files::write(&path, 0, &data).inspect_err(|_| drop(files::remove(&path))));
        return written.map(|()| name).map_err(|e| format!("Not saved: {e}"));
    }
    Err("Not saved: there are too many copies".into())
}

impl View {
    fn show(&mut self, path: String) {
        self.path = path;
        // First, to have the memory for the next one.
        (self.picture, self.small, self.zoom, self.film, self.crop) = (None, None, None, None, None);
        self.changed = false;
        self.note.clear();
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
            Ok((picture, film)) => {
                self.center = (picture.w as f64 / 2.0, picture.h as f64 / 2.0);
                self.picture = Some(Arc::new(picture));
                self.film = film;
            }
            Err(e) => self.message = e,
        }
    }

    /// Shows the next picture of a film if it is time. One with a single picture stays.
    fn play(&mut self, ui: &mut Ui) {
        let Some((film, due)) = &mut self.film else { return };
        let now = time_ms();
        if now >= *due {
            let time = film.next().or_else(|| {
                film.again();
                film.next()
            });
            let Some(time) = time else { return self.film = None };
            // After a pause it goes on from here.
            *due = (*due + time as u64).max(now);
            self.picture = Some(Arc::new(film.shown().clone().into()));
            self.small = None;
        }
        ui.wake_in(due.saturating_sub(now).max(10));
    }

    /// From here on there is something to save.
    fn change(&mut self, to: Picture) {
        self.picture = Some(Arc::new(to));
        (self.small, self.film, self.changed) = (None, None, true);
        self.note.clear();
    }

    fn save(&mut self) {
        let Some(picture) = self.picture.clone().filter(|_| self.saving.is_none()) else { return };
        let path = self.path.clone();
        match thread::spawn(move || save(&path, &picture)) {
            Ok(thread) => (self.saving, self.note) = (Some(thread), "Saving ...".into()),
            Err(_) => self.note = "Not saved: there is not enough memory".into(),
        }
    }

    fn look_after_saving(&mut self) {
        let Some(thread) = self.saving.take_if(|t| t.is_finished()) else { return };
        self.note = match thread.join() {
            Ok(name) => {
                self.changed = false;
                format!("Saved as {name}")
            }
            Err(e) => e,
        };
    }

    /// Takes the part that was chosen: its left, top, width and height.
    fn kept(&self) -> Option<[usize; 4]> {
        let ([a, b], p) = (self.crop??, self.picture.as_ref()?);
        let range = |a: f64, b: f64, most: usize| {
            let (from, to) = (a.min(b).max(0.0) as usize, (a.max(b) + 0.5) as usize);
            let from = from.min(most - 1);
            (from, to.clamp(from + 1, most) - from)
        };
        let ((x, w), (y, h)) = (range(a.0, b.0, p.w), range(a.1, b.1, p.h));
        Some([x, y, w, h])
    }

    fn cut(&mut self) {
        if let (Some([x, y, w, h]), Some(p)) = (self.kept(), &self.picture) {
            self.center = (w as f64 / 2.0, h as f64 / 2.0);
            self.change(p.part(x, y, w, h));
            self.zoom = None;
        }
        self.crop = None;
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
            self.change(p.right());
            self.crop = None;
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
        if self.crop.is_some() {
            // The same numbers as below.
            let pressed = ui.toolbar(area, &[("Cancel", true), ("Cut", self.kept().is_some())]);
            return pressed.map(|i| [7, 9][i]);
        }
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
                ("Crop", some),
                ("Save", self.changed && self.saving.is_none()),
            ],
        )
    }

    fn keys(&mut self, k: ui::Key) -> Option<usize> {
        if self.crop.is_some() {
            return match k.code {
                key::ENTER => Some(9),
                key::ESC => Some(7),
                _ => None,
            };
        }
        match (k.code, k.typed()) {
            _ if k.shortcut() == Some(b's') => self.changed.then_some(8),
            (_, Some('c' | 'C')) => Some(7),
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

    /// The place in the picture that is shown there.
    fn place(&self, area: Rect, x: i32, y: i32) -> (f64, f64) {
        let scale = self.scale(area);
        let middle = (area.x + area.w / 2, area.y + area.h / 2);
        (self.center.0 + (x - middle.0) as f64 / scale, self.center.1 + (y - middle.1) as f64 / scale)
    }

    fn mouse(&mut self, ui: &Ui, area: Rect) {
        if let Some(crop) = self.crop {
            match (ui.event, crop) {
                (Event::Down { x, y, .. }, _) if area.contains(x, y) => self.crop = Some(Some([self.place(area, x, y); 2])),
                (Event::Drag { x, y }, Some([from, _])) => self.crop = Some(Some([from, self.place(area, x, y)])),
                _ => {}
            }
            return;
        }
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
        if self.crop.is_some() {
            // Darker around what is chosen.
            let on_screen = |v: usize, start: i32| start + (v as f64 * scale) as i32;
            let r = self.kept().map_or(Rect::new(x, y, 0, 0), |[cx, cy, cw, ch]| {
                let (left, top) = (on_screen(cx, x), on_screen(cy, y));
                Rect::new(left, top, on_screen(cx + cw, x) - left, on_screen(cy + ch, y) - top)
            });
            let all = Rect::new(x, y, w, h);
            for dark in [
                Rect::new(all.x, all.y, all.w, r.y - all.y),
                Rect::new(all.x, r.bottom(), all.w, all.bottom() - r.bottom()),
                Rect::new(all.x, r.y, r.x - all.x, r.h),
                Rect::new(r.right(), r.y, all.right() - r.right(), r.h),
            ] {
                ui.canvas.round_alpha(dark, 0, 0, 130);
            }
            ui.canvas.outline(r, 0, 0xFF_FFFF);
        }
        ui.canvas.set_clip(clip);
    }
}

impl App for View {
    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_loading();
        self.look_after_saving();
        self.play(ui);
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
            Some(7) => self.crop = if self.crop.is_some() { None } else { self.picture.as_ref().map(|_| None) },
            Some(8) => self.save(),
            Some(9) => self.cut(),
            _ => {}
        }
        if pressed.is_some() || ui.key().is_some() {
            ui.wake_in(0); // The buttons may be other ones now.
        }
        let t = ui.theme;
        ui.canvas.fill(area, t.sidebar);
        let scale = self.scale(area);
        let larger = |size: usize, room: i32| size as f64 * scale > room as f64;
        if self.crop.is_none() && self.picture.as_ref().is_some_and(|p| larger(p.w, area.w) || larger(p.h, area.h)) {
            ui.cursor(area, windows::Cursor::Grab);
        }
        self.draw(ui, area);
        let mut line = foot.inset(4);
        line = Rect::new(line.x + 8, line.y, line.w - 16, line.h);
        if let Some(p) = &self.picture {
            let place = self.at().filter(|_| self.all.len() > 1);
            let place = place.map_or(String::new(), |i| format!("{} of {}   ", i + 1, self.all.len()));
            let percent = (self.scale(area) * 100.0 + 0.5) as i32;
            let state = match self.crop {
                Some(None) => "Drag over the part to keep",
                Some(_) => "Enter cuts it out",
                None if self.note.is_empty() && self.changed => "Changed, not saved",
                None => &self.note,
            };
            let text = format!("{place}{} x {}   {percent}%   {state}", p.w, p.h);
            ui.canvas.label(line, &text, Font::Ui, t.muted);
        } else {
            ui.canvas.centered(area, &self.message, Font::Ui, t.muted);
        }
        if !self.path.is_empty() {
            ui.set_title(file_name(&self.path));
        }
        if self.loading.is_some() || self.saving.is_some() {
            ui.wake_in(30);
        }
    }
}
