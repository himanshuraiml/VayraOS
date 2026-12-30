//! Pictures: shows, turns and crops pictures. What was changed is saved as a new PNG file; the
//! picture itself is never written to.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vayra_user::files::{self, file_name, full_path, join, Chosen, Kind};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pictures::{self, gif::Gif, Picture};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Event, MenuItem, Tool, Ui};
use vayra_user::windows;
use vayra_user::*;

entry!(main);

const STEP: f64 = 1.25;
const LARGEST: f64 = 16.0;
const SMALLEST: f64 = 0.02;
/// Drawings have no fixed pixel size; render them at this width.
const DRAWN: usize = 1600;
/// Estimated bytes per pixel while unpacking, rotating and showing.
const BYTES_PER_PIXEL: u64 = 16;
/// Strict limits for background film-strip thumbnails so input and memory stay safe.
const THUMB_W: usize = 48;
const THUMB_H: usize = 36;
const THUMB_MAX_FILE: u64 = 2 << 20;
const THUMB_MAX_PIXELS: usize = 2_000_000;
const THUMB_CACHE_LIMIT: usize = 24;
const THUMB_MIN_FREE: u64 = 16 << 20;
const STRIP_H: i32 = 52;
const FOOT_H: i32 = 28;

type Film = Gif<Vec<u8>>;

struct View {
    path: String,
    chosen: Option<Arc<Chosen>>,
    /// Other pictures in the folder, sorted, including this one.
    all: Vec<String>,
    picture: Option<Arc<Picture>>,
    film: Option<(Film, u64)>,
    changed: bool,
    saving: Option<JoinHandle<Result<String, String>>>,
    note: String,
    crop: Option<Option<[(f64, f64); 2]>>,
    small: Option<Picture>,
    loading: Option<(String, JoinHandle<Result<(Picture, Option<(Film, u64)>), String>>)>,
    /// Strictly bounded thumbnail cache (`None` = skipped/failed).
    thumbs: BTreeMap<String, Option<Picture>>,
    thumb_job: Option<(String, JoinHandle<Option<Picture>>)>,
    more_open: bool,
    message: String,
    zoom: Option<f64>,
    center: (f64, f64),
    held: Option<(i32, i32)>,
}

fn main(_: u64) -> u32 {
    let mut app = View {
        path: String::new(),
        chosen: None,
        all: Vec::new(),
        picture: None,
        film: None,
        changed: false,
        saving: None,
        note: String::new(),
        crop: None,
        small: None,
        loading: None,
        thumbs: BTreeMap::new(),
        thumb_job: None,
        more_open: false,
        message: "Open a PNG, JPEG, WebP, GIF, SVG or BMP image to view, rotate or crop it.".into(),
        zoom: None,
        center: (0.0, 0.0),
        held: None,
    };
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let folder = &path[..path.rfind('/').unwrap_or(0).max(1)];
        let entries = files::list(folder).unwrap_or_default().into_iter();
        let shown = entries.filter(|e| e.stat.kind == Kind::File && pictures::is_picture(&e.name));
        app.all = shown.map(|e| join(folder, &e.name)).collect();
        app.all.sort_by_key(|p| p.to_lowercase());
        app.show(path, None);
    }
    ui::run("view", (760, 560), None, &mut app)
}

fn decode_bytes(data: Vec<u8>, free: u64, size: u64) -> Result<(Picture, Option<(Film, u64)>), String> {
    let most = free.saturating_sub(size) / BYTES_PER_PIXEL;
    if pictures::gif::is(&data) {
        let film = Gif::new(data, most as usize).and_then(|mut film| Some((film.next()?, film)));
        let (time, film) = film.ok_or("This picture is damaged or too large")?;
        let first = film.shown().clone().into();
        return Ok((first, Some((film, time_ms().saturating_add(time as u64)))));
    }
    match pictures::decode_for(&data, (DRAWN, 0), most as usize) {
        Some(Some((picture, _))) => Ok((picture, None)),
        Some(None) => Err("This picture is damaged or too large".into()),
        None => Err("This is not a picture that can be shown".into()),
    }
}

fn load(path: &str) -> Result<(Picture, Option<(Film, u64)>), String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    let free = free_memory();
    if size > free / 4 {
        return Err("This picture is too large for the free memory".into());
    }
    let data = files::read_all(path).map_err(|e| format!("{e}"))?;
    decode_bytes(data, free, size)
}

fn load_chosen(chosen: Arc<Chosen>) -> Result<(Picture, Option<(Film, u64)>), String> {
    let size = chosen.size;
    let free = free_memory();
    if size > free / 4 {
        return Err("This picture is too large for the free memory".into());
    }
    let data = chosen.read(0, size as usize);
    decode_bytes(data, free, size)
}

fn load_thumb(path: &str) -> Option<Picture> {
    if free_memory() < THUMB_MIN_FREE {
        return None;
    }
    let size = files::stat(path).ok()?.size;
    if size == 0 || size > THUMB_MAX_FILE {
        return None;
    }
    let data = files::read_all(path).ok()?;
    let pic = pictures::decode_for(&data, (96, 0), THUMB_MAX_PIXELS)??.0;
    let scale = (THUMB_W as f64 / pic.w.max(1) as f64).min(THUMB_H as f64 / pic.h.max(1) as f64).min(1.0);
    let tw = ((pic.w as f64 * scale + 0.5) as usize).clamp(1, THUMB_W);
    let th = ((pic.h as f64 * scale + 0.5) as usize).clamp(1, THUMB_H);
    Some(if tw < pic.w || th < pic.h { pic.shrunk(tw, th) } else { pic })
}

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
    fn show(&mut self, path: String, chosen: Option<Arc<Chosen>>) {
        self.path = path;
        self.chosen = chosen;
        (self.picture, self.small, self.zoom, self.film, self.crop) = (None, None, None, None, None);
        self.changed = false;
        self.note.clear();
        self.message = "Loading ...".into();
        self.load();
    }

    fn load(&mut self) {
        if self.loading.is_some() {
            return;
        }
        let path = self.path.clone();
        let chosen = self.chosen.clone();
        let spawned = match chosen {
            Some(c) => thread::spawn(move || load_chosen(c)),
            None => thread::spawn(move || load(&path)),
        };
        match spawned {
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

    fn look_after_thumbs(&mut self, visible_paths: &[String]) {
        if let Some((path, handle)) = self.thumb_job.take_if(|j| j.1.is_finished()) {
            let thumb = handle.join();
            if self.thumbs.len() >= THUMB_CACHE_LIMIT {
                if let Some(first_key) = self.thumbs.keys().find(|k| !visible_paths.contains(*k)).cloned() {
                    self.thumbs.remove(&first_key);
                }
            }
            self.thumbs.insert(path, thumb);
        }
        if self.thumb_job.is_some() || self.loading.is_some() || self.saving.is_some() || self.crop.is_some() {
            return;
        }
        if free_memory() < THUMB_MIN_FREE {
            return;
        }
        if let Some(next) = visible_paths.iter().find(|p| !self.thumbs.contains_key(*p)).cloned() {
            let job_path = next.clone();
            if let Ok(handle) = thread::spawn(move || load_thumb(&job_path)) {
                self.thumb_job = Some((next, handle));
            } else {
                self.thumbs.insert(next, None);
            }
        }
    }

    fn play(&mut self, ui: &mut Ui) {
        let Some((film, due)) = &mut self.film else { return };
        let now = time_ms();
        if now >= *due {
            let time = film.next().or_else(|| {
                film.again();
                film.next()
            });
            let Some(time) = time else { return self.film = None };
            *due = (*due + time as u64).max(now);
            self.picture = Some(Arc::new(film.shown().clone().into()));
            self.small = None;
        }
        ui.wake_in(due.saturating_sub(now).max(10));
    }

    fn change(&mut self, to: Picture) {
        self.picture = Some(Arc::new(to));
        (self.small, self.film, self.changed) = (None, None, true);
        self.note.clear();
    }

    fn save(&mut self) {
        if self.chosen.is_some() {
            self.note = "Open from Files to save a copy".into();
            return;
        }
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

    fn other(&self, by: isize) -> Option<&String> {
        self.all.get(self.at()?.checked_add_signed(by)?)
    }

    fn go(&mut self, by: isize) {
        if let Some(path) = self.other(by).cloned() {
            self.show(path, None);
        }
    }

    fn open_file(&mut self) {
        if windows::choose().is_err() {
            self.note = "Could not open the file chooser".into();
        }
    }

    fn turn(&mut self) {
        if let Some(p) = &self.picture {
            self.center = (p.h as f64 - self.center.1, self.center.0);
            self.change(p.right());
            self.crop = None;
        }
    }

    fn stage_rect(&self, area: Rect) -> Rect {
        let pad = if area.w > 160 && area.h > 140 { 16 } else { 8 };
        area.inset(pad)
    }

    fn scale(&self, stage: Rect) -> f64 {
        let Some(p) = &self.picture else { return 1.0 };
        self.zoom.unwrap_or_else(|| (stage.w.max(1) as f64 / p.w.max(1) as f64).min(stage.h.max(1) as f64 / p.h.max(1) as f64).min(1.0))
    }

    fn zoom_by(&mut self, factor: f64, stage: Rect) {
        let now = self.scale(stage);
        let mut to = (now * factor).clamp(SMALLEST.min(now), LARGEST);
        if (now < 0.99 && to > 0.99 || now > 1.01 && to < 1.01) && factor != 1.0 {
            to = 1.0;
        }
        self.zoom = Some(to);
    }

    fn draw_toolbar(&mut self, ui: &mut Ui, area: &mut Rect, percent: i32) -> Option<usize> {
        let some = self.picture.is_some();
        if self.crop.is_some() {
            let tools = [
                Tool::Text { label: "Cancel  Esc", enabled: true },
                Tool::Space,
                Tool::Main { label: "Cut  Enter", enabled: self.kept().is_some() },
            ];
            return ui.tools(area, &tools).map(|i| [7, 99, 9][i]);
        }

        let t = ui.theme;
        const H: i32 = 46;
        const BTN: i32 = 32;
        const GAP: i32 = 4;
        const PAD: i32 = 8;

        // Fall back to `ui.tools` overflow menu when narrow so every action remains reachable.
        if area.w < 430 {
            let can_save = self.changed && self.saving.is_none() && self.chosen.is_none();
            let tools = [
                Tool::Icon { icon: "chevron-left", name: "Previous  Left", enabled: self.other(-1).is_some(), on: false },
                Tool::Icon { icon: "chevron-right", name: "Next  Right", enabled: self.other(1).is_some(), on: false },
                Tool::Line,
                Tool::Icon { icon: "zoom-out", name: "Zoom out  -", enabled: some, on: false },
                Tool::Icon { icon: "zoom-in", name: "Zoom in  +", enabled: some, on: false },
                Tool::Icon { icon: "fit", name: "Fit to window  0", enabled: some, on: self.zoom.is_none() },
                Tool::Line,
                Tool::Icon { icon: "rotate", name: "Rotate  R", enabled: some, on: false },
                Tool::Icon { icon: "crop", name: "Crop  C", enabled: some, on: false },
                Tool::Icon { icon: "save", name: "Save copy  Ctrl+S", enabled: can_save, on: false },
                Tool::Icon { icon: "open", name: "Open file  Ctrl+O", enabled: true, on: false },
            ];
            return ui.tools(area, &tools).and_then(|i| match i {
                0 => Some(0),
                1 => Some(1),
                3 => Some(2),
                4 => Some(3),
                5 => Some(4),
                7 => Some(6),
                8 => Some(7),
                9 => Some(8),
                10 => Some(10),
                _ => None,
            });
        }

        let bar = area.cut_top(H);
        let y = bar.y + (H - BTN) / 2;
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

        let can_save = self.changed && self.saving.is_none() && self.chosen.is_none();
        let more_r = Rect::new(bar.right() - PAD - BTN, y, BTN, BTN);
        let mut action = None;

        if self.more_open {
            let items = [
                MenuItem { label: "Actual size (100%)  1", icon: None, enabled: some, checked: some && self.zoom == Some(1.0), line: false },
                MenuItem { label: "Fit to window  0", icon: Some("fit"), enabled: some, checked: some && self.zoom.is_none(), line: false },
                MenuItem { label: "Rotate right  R", icon: Some("rotate"), enabled: some, checked: false, line: true },
                MenuItem { label: "Crop  C", icon: Some("crop"), enabled: some, checked: false, line: false },
                MenuItem { label: "Save copy  Ctrl+S", icon: Some("save"), enabled: can_save, checked: false, line: true },
                MenuItem { label: "Open file  Ctrl+O", icon: Some("open"), enabled: true, checked: false, line: false },
            ];
            if let Some(pick) = ui.menu((more_r.right(), more_r.bottom() + 4), &items) {
                self.more_open = false;
                action = match pick {
                    Some(0) => Some(5),
                    Some(1) => Some(4),
                    Some(2) => Some(6),
                    Some(3) => Some(7),
                    Some(4) => Some(8),
                    Some(5) => Some(10),
                    _ => None,
                };
            }
        }

        let mut x = bar.x + PAD;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-left", "Previous  Left", self.other(-1).is_some(), false) {
            action = Some(0);
        }
        x += BTN + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-right", "Next  Right", self.other(1).is_some(), false) {
            action = Some(1);
        }
        x += BTN + 8;
        ui.canvas.fill(Rect::new(x, bar.y + (H - 20) / 2, 1, 20), t.line);
        x += 9;

        if ui.icon_button(Rect::new(x, y, BTN, BTN), "zoom-out", "Zoom out  -", some, false) {
            action = Some(2);
        }
        x += BTN + GAP;
        let pct_text = if some { format!("{percent}%") } else { String::from("—") };
        let pct_w = 50;
        let pct_r = Rect::new(x, y, pct_w, BTN);
        let pct_over = some && ui.is_over(pct_r);
        if pct_over {
            ui.canvas.round(pct_r, 8, t.hover);
        }
        ui.canvas.centered(pct_r, &pct_text, Font::Small, if some { t.text } else { t.muted });
        if some && ui.pressed(pct_r).is_some() {
            action = Some(5);
        }
        x += pct_w + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "zoom-in", "Zoom in  +", some, false) {
            action = Some(3);
        }
        x += BTN + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "fit", "Fit to window  0", some, some && self.zoom.is_none()) {
            action = Some(4);
        }
        x += BTN + 8;
        ui.canvas.fill(Rect::new(x, bar.y + (H - 20) / 2, 1, 20), t.line);
        x += 9;

        if ui.icon_button(Rect::new(x, y, BTN, BTN), "rotate", "Rotate  R", some, false) {
            action = Some(6);
        }
        x += BTN + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "crop", "Crop  C", some, false) {
            action = Some(7);
        }

        if self.changed && self.chosen.is_none() {
            let save_w = 68;
            let save_r = Rect::new(more_r.x - GAP - save_w, y, save_w, BTN);
            if can_save && ui.main_button(save_r, "Save", t.button) {
                action = Some(8);
            } else if !can_save {
                let _ = ui.button(save_r, "Save", false);
            }
        }
        if ui.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
        }
        action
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
            _ if k.shortcut() == Some(b'o') => Some(10),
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

    fn place(&self, stage: Rect, x: i32, y: i32) -> (f64, f64) {
        let scale = self.scale(stage);
        let middle = (stage.x + stage.w / 2, stage.y + stage.h / 2);
        (self.center.0 + (x - middle.0) as f64 / scale, self.center.1 + (y - middle.1) as f64 / scale)
    }

    fn mouse(&mut self, ui: &Ui, area: Rect, stage: Rect) {
        if let Some(crop) = self.crop {
            match (ui.event, crop) {
                (Event::Down { x, y, .. }, _) if area.contains(x, y) => self.crop = Some(Some([self.place(stage, x, y); 2])),
                (Event::Drag { x, y }, Some([from, _])) => self.crop = Some(Some([from, self.place(stage, x, y)])),
                _ => {}
            }
            return;
        }
        match ui.event {
            Event::Down { x, y, clicks } if area.contains(x, y) => {
                self.held = Some((x, y));
                if clicks == 2 {
                    let whole = self.zoom.is_none() && self.scale(stage) < 1.0;
                    self.zoom = whole.then_some(1.0);
                }
            }
            Event::Drag { x, y } => {
                let scale = self.scale(stage);
                if let Some((ox, oy)) = self.held.replace((x, y)) {
                    self.center.0 -= (x - ox) as f64 / scale;
                    self.center.1 -= (y - oy) as f64 / scale;
                } else {
                    self.held = None;
                }
            }
            Event::Up => self.held = None,
            Event::Wheel(steps) => {
                for _ in 0..steps.unsigned_abs().min(10) {
                    self.zoom_by(if steps < 0 { STEP } else { 1.0 / STEP }, stage);
                }
            }
            _ => {}
        }
    }

    fn draw_picture(&mut self, ui: &mut Ui, area: Rect, stage: Rect) {
        let scale = self.scale(stage);
        let Some(p) = &self.picture else { return };
        let long = |v: usize| ((v as f64 * scale + 0.5) as i32).max(1);
        let (w, h) = (long(p.w), long(p.h));
        let place = |center: &mut f64, size: usize, long: i32, start: i32, room: i32| {
            let half = room.max(1) as f64 / 2.0 / scale;
            *center = if long <= room { size as f64 / 2.0 } else { center.clamp(half, size as f64 - half) };
            start + room / 2 - (*center * scale) as i32
        };
        let x = place(&mut self.center.0, p.w, w, stage.x, stage.w);
        let y = place(&mut self.center.1, p.h, h, stage.y, stage.h);
        let shrunk = (w as usize, h as usize);
        if scale >= 1.0 {
            self.small = None;
        } else if self.small.as_ref().is_none_or(|s| (s.w, s.h) != shrunk) {
            self.small = None;
            self.small = Some(p.shrunk(shrunk.0.min(p.w), shrunk.1.min(p.h)));
        }
        let shown = self.small.as_ref().unwrap_or(p);
        let pic_r = Rect::new(x, y, w, h);
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(area.intersect(clip));
        ui.canvas.shadow(pic_r, 0, 10, if ui.theme.is_light() { 42 } else { 75 });
        ui.canvas.picture(pic_r, &shown.pixels, shown.w as i32, shown.h as i32);
        if self.crop.is_some() {
            let on_screen = |v: usize, start: i32| start + (v as f64 * scale) as i32;
            let r = self.kept().map_or(Rect::new(x, y, 0, 0), |[cx, cy, cw, ch]| {
                let (left, top) = (on_screen(cx, x), on_screen(cy, y));
                Rect::new(left, top, on_screen(cx + cw, x) - left, on_screen(cy + ch, y) - top)
            });
            for dark in [
                Rect::new(pic_r.x, pic_r.y, pic_r.w, r.y - pic_r.y),
                Rect::new(pic_r.x, r.bottom(), pic_r.w, pic_r.bottom() - r.bottom()),
                Rect::new(pic_r.x, r.y, r.x - pic_r.x, r.h),
                Rect::new(r.right(), r.y, pic_r.right() - r.right(), r.h),
            ] {
                ui.canvas.round_alpha(dark, 0, 0, 130);
            }
            ui.canvas.outline(r, 0, 0xFF_FFFF);
        }
        ui.canvas.set_clip(clip);
    }

    fn draw_strip(&mut self, ui: &mut Ui, strip: Rect) {
        let t = ui.theme;
        ui.canvas.fill(strip, t.window);
        ui.canvas.fill(Rect::new(strip.x, strip.y, strip.w, 1), t.line);

        let slot_w = THUMB_W as i32 + 8;
        let slot_h = THUMB_H as i32 + 8;
        let gap = 6;
        let max_slots = (((strip.w - 24) + gap) / (slot_w + gap)).clamp(1, 12) as usize;
        let count = self.all.len().min(max_slots);
        let cur = self.at().unwrap_or(0);
        let start = cur.saturating_sub(count / 2).min(self.all.len().saturating_sub(count));
        let visible_paths: Vec<String> = self.all[start..start + count].to_vec();
        self.look_after_thumbs(&visible_paths);

        let total_w = count as i32 * slot_w + (count as i32 - 1) * gap;
        let mut x = strip.x + (strip.w - total_w) / 2;
        let y = strip.y + (strip.h - slot_h) / 2;
        let mut pick = None;

        for (offset, path) in visible_paths.iter().enumerate() {
            let idx = start + offset;
            let slot = Rect::new(x, y, slot_w, slot_h);
            let is_cur = idx == cur;
            let over = ui.is_over(slot);
            if is_cur {
                ui.canvas.round(slot, 6, t.selection);
                ui.canvas.outline(slot, 6, t.accent);
            } else if over {
                ui.canvas.round(slot, 6, t.hover);
            }
            let inner = slot.inset(4);
            match self.thumbs.get(path).and_then(Option::as_ref) {
                Some(thumb) => {
                    let scale = (inner.w as f64 / thumb.w.max(1) as f64).min(inner.h as f64 / thumb.h.max(1) as f64).min(1.0);
                    let dw = ((thumb.w as f64 * scale + 0.5) as i32).max(1);
                    let dh = ((thumb.h as f64 * scale + 0.5) as i32).max(1);
                    let pr = Rect::new(inner.x + (inner.w - dw) / 2, inner.y + (inner.h - dh) / 2, dw, dh);
                    ui.canvas.picture(pr, &thumb.pixels, thumb.w as i32, thumb.h as i32);
                }
                None => {
                    ui.canvas.round(inner, 4, t.card);
                    ui.canvas.symbol(Rect::new(inner.x + (inner.w - 16) / 2, inner.y + (inner.h - 16) / 2, 16, 16), "pictures", t.muted, t.muted);
                }
            }
            if ui.pressed(slot).is_some() && !is_cur {
                pick = Some(path.clone());
            }
            x += slot_w + gap;
        }
        if let Some(path) = pick {
            self.show(path, None);
        }
    }
}

impl App for View {
    fn chosen(&mut self, ui: &mut Ui, file: Chosen) {
        let path = file.path.clone();
        self.all = alloc::vec![path.clone()];
        self.show(path, Some(Arc::new(file)));
        ui.wake_in(0);
    }

    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_loading();
        self.look_after_saving();
        self.play(ui);

        let mut area = ui.area;
        let show_strip = self.all.len() > 1 && area.h >= 300;
        let foot = area.cut_bottom(FOOT_H);
        let strip = show_strip.then(|| area.cut_bottom(STRIP_H));

        let pre_stage = self.stage_rect(Rect::new(area.x, area.y + 46, area.w, (area.h - 46).max(1)));
        let percent = (self.scale(pre_stage) * 100.0 + 0.5) as i32;
        let pressed = self.draw_toolbar(ui, &mut area, percent);
        let stage = self.stage_rect(area);

        if self.picture.is_some() {
            self.mouse(ui, area, stage);
        }
        match pressed.or_else(|| ui.key().and_then(|k| self.keys(k))) {
            Some(0) => self.go(-1),
            Some(1) => self.go(1),
            Some(2) => self.zoom_by(1.0 / STEP, stage),
            Some(3) => self.zoom_by(STEP, stage),
            Some(4) => self.zoom = None,
            Some(5) => self.zoom = Some(1.0),
            Some(6) => self.turn(),
            Some(7) => self.crop = if self.crop.is_some() { None } else { self.picture.as_ref().map(|_| None) },
            Some(8) => self.save(),
            Some(9) => self.cut(),
            Some(10) => self.open_file(),
            _ => {}
        }
        if pressed.is_some() || ui.key().is_some() {
            ui.wake_in(0);
        }

        let t = ui.theme;
        let ground = if t.is_light() { t.card } else { t.sidebar };
        ui.canvas.fill(area, ground);

        let scale = self.scale(stage);
        let larger = |size: usize, room: i32| size as f64 * scale > room as f64;
        if self.crop.is_none() && self.picture.as_ref().is_some_and(|p| larger(p.w, stage.w) || larger(p.h, stage.h)) {
            ui.cursor(area, windows::Cursor::Grab);
        }
        if self.picture.is_some() {
            self.draw_picture(ui, area, stage);
        } else if self.path.is_empty() {
            if ui.empty(area, "pictures", "No picture open", &self.message, Some("Open picture")) {
                self.open_file();
            }
        } else if self.loading.is_some() {
            ui.canvas.centered(area, "Loading ...", Font::Ui, t.muted);
        } else {
            if ui.empty(area, "warning", "Could not open picture", &self.message, Some("Open picture")) {
                self.open_file();
            }
        }

        if let Some(strip_r) = strip {
            self.draw_strip(ui, strip_r);
        }

        // Footer bar kept clear of rounded lower window corners.
        let foot_bg = if t.is_light() { t.sidebar } else { t.window };
        ui.canvas.fill(foot, foot_bg);
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
        let line = Rect::new(foot.x + 16, foot.y, (foot.w - 32).max(0), foot.h);
        if let Some(p) = &self.picture {
            let place = self.at().filter(|_| self.all.len() > 1).map_or(String::new(), |i| format!("{} of {}   ", i + 1, self.all.len()));
            let pct = (self.scale(stage) * 100.0 + 0.5) as i32;
            let left_text = format!("{place}{} x {}   {pct}%", p.w, p.h);
            let state = match self.crop {
                Some(None) => "Drag over the part to keep",
                Some(_) => "Enter cuts it out",
                None if self.note.is_empty() && self.changed => "Changed, not saved",
                None => &self.note,
            };
            ui.canvas.label(line, &left_text, Font::Small, t.muted);
            if !state.is_empty() {
                let sw = Font::Small.width(state).min((line.w - Font::Small.width(&left_text) - 12).max(0));
                if sw > 24 {
                    ui.canvas.label(Rect::new(line.right() - sw, line.y, sw, line.h), state, Font::Small, t.muted);
                }
            }
        }

        if !self.path.is_empty() {
            ui.set_title(file_name(&self.path));
        }
        if self.loading.is_some() || self.saving.is_some() || self.thumb_job.is_some() {
            ui.wake_in(30);
        }
    }
}
