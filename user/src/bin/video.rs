//! Videos: plays films from the documents, with subtitles, also on the whole screen.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_media::subtitles::{self, Subtitle};
use vayra_user::files::{file_name, full_path, join, Kind};
use vayra_user::gfx::{Font, Rect, WHITE};
use vayra_user::movie::{is_film, Film, Pipe};
use vayra_user::sound::File;
use vayra_user::ui::{self, key, App, Event, Key, Ui};
use vayra_user::windows::Cursor;
use vayra_user::*;

entry!(main);

const FOLDER: &str = "/Documents";
const MAX_FILMS: usize = 1000;
/// Folders within folders that are looked at.
const MAX_DEPTH: usize = 5;
const MAX_SUBTITLES: u64 = 4 << 20;
const ROW: i32 = 36;
const CONTROLS: i32 = 74;
/// How often the film gets more to do while it plays.
const TICK_MS: u64 = 100;
/// On the whole screen the controls disappear so long after the mouse was moved.
const SHOWN_MS: u64 = 2500;
const BLACK: u32 = 0;
const LIGHT: u32 = 0xE8_ECF2;
const DIM: u32 = 0x94_A3B8;
const ACCENT: u32 = 0x38_BDF8;

struct Videos {
    films: Vec<String>,
    /// The one that is shown.
    current: Option<usize>,
    selected: usize,
    first: usize,
    visible: usize,
    film: Option<Film<File>>,
    /// Where decoders report.
    pipe: Pipe,
    /// What is seen now, and its width and height.
    picture: Vec<u32>,
    size: (i32, i32),
    subtitles: Vec<Subtitle>,
    with_subtitles: bool,
    /// 0 to 100.
    volume: u8,
    muted: bool,
    ended: bool,
    /// The user moves the mouse along the film: where it will go on.
    dragged: Option<u64>,
    shown_until: u64,
    message: String,
}

fn main(_: u64) -> u32 {
    let Ok(pipe) = env::pipe() else { return 1 };
    let mut app = Videos {
        films: Vec::new(),
        current: None,
        selected: 0,
        first: 0,
        visible: 1,
        film: None,
        pipe,
        picture: Vec::new(),
        size: (0, 0),
        subtitles: Vec::new(),
        with_subtitles: true,
        volume: 100,
        muted: false,
        ended: false,
        dragged: None,
        shown_until: 0,
        message: String::new(),
    };
    collect(FOLDER, MAX_DEPTH, &mut app.films);
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let at = app.films.iter().position(|f| *f == path).unwrap_or_else(|| {
            app.films.insert(0, path);
            0
        });
        app.start(at);
    }
    ui::run("video", (860, 520), Some(pipe.1), &mut app)
}

fn collect(folder: &str, depth: usize, films: &mut Vec<String>) {
    for e in files::list(folder).unwrap_or_default() {
        let path = join(folder, &e.name);
        match e.stat.kind {
            Kind::Dir if depth > 0 => collect(&path, depth - 1, films),
            Kind::File if is_film(&e.name) && films.len() < MAX_FILMS => films.push(path),
            _ => {}
        }
    }
}

/// The subtitles that lie next to a film.
fn load_subtitles(path: &str) -> Vec<Subtitle> {
    let stem = path.rsplit_once('.').map_or(path, |p| p.0);
    let file = ["srt", "vtt"].iter().find_map(|end| {
        let name = format!("{stem}.{end}");
        let stat = files::stat(&name).ok().filter(|s| s.kind == Kind::File && s.size <= MAX_SUBTITLES)?;
        let mut data = Vec::new();
        while (data.len() as u64) < stat.size {
            let part = files::read(&name, data.len() as u64).ok().filter(|p| !p.is_empty())?;
            data.extend(part);
        }
        Some(data)
    });
    file.map_or(Vec::new(), |f| subtitles::subtitles(&String::from_utf8_lossy(&f)))
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        hours => format!("{hours}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// What can be pressed below a film.
struct Places {
    bar: Rect,
    back: Rect,
    play: Rect,
    next: Rect,
    speaker: Rect,
    volume: Rect,
    texts: Rect,
    full: Rect,
    list: Rect,
}

impl Places {
    fn of(area: Rect) -> Self {
        let y = area.bottom() - 42;
        let left = |i: i32| Rect::new(area.x + 12 + 42 * i, y, 38, 34);
        let right = |i: i32| Rect::new(area.right() - 12 - 46 * (i + 1), y, 42, 34);
        let speaker = left(3);
        let volume = Rect::new(speaker.right() + 4, y, if area.w > 620 { 80 } else { 0 }, 34);
        let bar = Rect::new(area.x + 14, area.y + 6, area.w - 28, 22);
        Self { bar, back: left(0), play: left(1), next: left(2), speaker, volume, full: right(0), texts: right(1), list: right(2) }
    }
}

impl Videos {
    fn start(&mut self, at: usize) {
        self.stop();
        let Some(path) = self.films.get(at) else { return };
        (self.current, self.selected) = (Some(at), at);
        self.subtitles = load_subtitles(path);
        let film = File::open(path).and_then(|f| Film::open(f, Some(self.pipe)));
        match film {
            Ok(film) => {
                self.film = Some(film);
                let volume = self.loudness();
                self.with_film(|f| f.set_volume(volume));
                self.with_film(|f| f.play(true));
            }
            Err(why) => self.message = why,
        }
    }

    fn stop(&mut self) {
        (self.film, self.current, self.dragged, self.ended) = (None, None, None, false);
        (self.picture, self.size) = (Vec::new(), (0, 0));
        self.subtitles.clear();
        self.message.clear();
    }

    /// Does something with the film; if that fails, it ends.
    fn with_film<T>(&mut self, what: impl FnOnce(&mut Film<File>) -> Result<T, String>) -> Option<T> {
        match what(self.film.as_mut()?) {
            Ok(value) => Some(value),
            Err(why) => {
                self.message = why;
                self.film = None;
                None
            }
        }
    }

    fn loudness(&self) -> u8 {
        if self.muted { 0 } else { self.volume }
    }

    fn set_volume(&mut self, volume: i32, muted: bool) {
        (self.volume, self.muted) = (volume.clamp(0, 100) as u8, muted);
        let volume = self.loudness();
        self.with_film(|f| f.set_volume(volume));
    }

    fn play_or_pause(&mut self) {
        let again = core::mem::take(&mut self.ended);
        self.with_film(|f| {
            if again {
                f.seek_ms(0)?;
            }
            f.play(!f.playing())
        });
    }

    fn go_to(&mut self, ms: u64) {
        self.ended = false;
        self.with_film(|f| f.seek_ms(ms));
    }

    fn go_by(&mut self, seconds: i64) {
        let at = self.film.as_ref().map_or(0, |f| f.position_ms());
        self.go_to(at.saturating_add_signed(seconds * 1000));
    }

    fn next(&mut self, by: isize) {
        let at = self.current.unwrap_or(0).saturating_add_signed(by);
        if at < self.films.len() && Some(at) != self.current {
            self.start(at);
        }
    }

    /// Lets the film go on. Returns whether there is something new to see.
    fn step(&mut self, ui: &mut Ui) -> bool {
        let Some(goes_on) = self.with_film(|f| f.tick()) else { return false };
        let Some(film) = &mut self.film else { return false };
        if let Some(why) = film.lacks.take() {
            self.message = why;
        }
        let mut is_new = false;
        if let Some(shown) = film.picture() {
            if shown.read(&mut self.picture).is_some() {
                self.size = (shown.size.0 as i32, shown.size.1 as i32);
                is_new = true;
            }
        }
        if film.playing() {
            if goes_on {
                ui.wake_in(film.next_in().unwrap_or(TICK_MS).min(TICK_MS));
            } else {
                self.ended = true;
                self.with_film(|f| f.play(false));
                is_new = true;
            }
        }
        is_new
    }

    fn keys(&mut self, ui: &mut Ui, k: Key) {
        if self.current.is_none() {
            let last = self.films.len().saturating_sub(1);
            match k.code {
                key::ENTER => self.start(self.selected),
                key::UP => self.selected = self.selected.saturating_sub(1),
                key::DOWN => self.selected = (self.selected + 1).min(last),
                _ => return,
            }
            self.first = ui::scroll_to(self.first, self.visible, self.selected);
            return;
        }
        let far = if k.shift() { 60 } else { 10 };
        match (k.code, k.char.to_ascii_lowercase()) {
            (_, ' ') => self.play_or_pause(),
            (key::LEFT, _) => self.go_by(-far),
            (key::RIGHT, _) => self.go_by(far),
            (key::UP, _) => self.set_volume(self.volume as i32 + 5, false),
            (key::DOWN, _) => self.set_volume(self.volume as i32 - 5, false),
            (key::HOME, _) => self.go_to(0),
            (key::PAGE_UP, _) | (_, 'p') => self.next(-1),
            (key::PAGE_DOWN, _) | (_, 'n') => self.next(1),
            (key::ESC, _) if ui.full => ui.set_full(false),
            (key::ESC, _) => self.stop(),
            (_, 'f') => ui.set_full(!ui.full),
            (_, 'm') => self.set_volume(self.volume as i32, !self.muted),
            (_, 's') => self.with_subtitles = !self.with_subtitles,
            _ => return,
        }
        self.shown_until = time_ms() + SHOWN_MS;
    }

    fn list(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let mut area = ui.area.inset(14);
        let top = area.cut_top(38);
        ui.canvas.label(top, "Videos", Font::Title, t.text);
        if !self.message.is_empty() {
            let line = area.cut_top(28);
            ui.canvas.label(line, &self.message, Font::Ui, t.amber);
        }
        if self.films.is_empty() {
            for text in ["No films here yet.", "Put WebM or MP4 files with AV1, VP8 or VP9 into Documents."] {
                let line = area.cut_top(28);
                ui.canvas.centered(line, text, Font::Ui, t.muted);
            }
            return;
        }
        self.visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.films.len());
        let mut chosen = None;
        for (row, (i, path)) in self.films.iter().enumerate().skip(self.first).take(self.visible).enumerate() {
            let r = Rect::new(area.x, area.y + row as i32 * ROW, area.w, ROW);
            chosen = ui.pressed(r).map(|clicks| (i, clicks)).or(chosen);
            if i == self.selected {
                ui.canvas.round(r.inset(2), 6, t.accent_soft);
            }
            ui.canvas.film(Rect::new(r.x + 10, r.y + 8, 20, 20), t.muted, t.accent);
            let folder = path.strip_prefix(FOLDER).and_then(|p| p.rsplit_once('/')).map_or("", |p| p.0).trim_start_matches('/');
            let side = Font::Ui.width(folder).min(r.w / 3);
            ui.canvas.label(Rect::new(r.x + 40, r.y, r.w - 60 - side, ROW), file_name(path), Font::Ui, t.text);
            ui.canvas.label(Rect::new(r.right() - 10 - side, r.y, side, ROW), folder, Font::Ui, t.muted);
        }
        if let Some((i, clicks)) = chosen {
            self.selected = i;
            if clicks > 1 {
                self.start(i);
            }
        }
        ui.scrollbar(area, self.first, self.visible, self.films.len());
    }

    fn show(&mut self, ui: &mut Ui) {
        let mut stage = ui.area;
        let controls = if ui.full { Rect::new(0, stage.bottom() - CONTROLS, stage.w, CONTROLS) } else { stage.cut_bottom(CONTROLS) };
        let is_playing = self.film.as_ref().is_some_and(|f| f.playing());
        let has_controls = !ui.full || !is_playing || self.dragged.is_some() || time_ms() < self.shown_until;
        if ui.full {
            ui.follow_mouse();
        }
        let below = has_controls && controls.contains_event(ui);
        if let (Some(clicks), false) = (ui.pressed(stage), below) {
            // The first press of two is undone by the second one.
            self.play_or_pause();
            if clicks == 2 {
                ui.set_full(!ui.full);
            }
        }
        if self.size.0 == 0 || !self.fitted(stage).covers(stage) {
            ui.canvas.fill(stage, BLACK);
        }
        let place = self.fitted(stage);
        if let Some(film) = &mut self.film {
            film.set_size(place.w as u32, place.h as u32);
        }
        if self.size.0 > 0 {
            ui.canvas.picture(place, &self.picture, self.size.0, self.size.1);
        } else if self.message.is_empty() {
            let name = self.current.and_then(|c| self.films.get(c)).map_or("", |f| file_name(f));
            ui.canvas.centered(stage, name, Font::Title, DIM);
        }
        let mut bottom = stage.bottom() - if ui.full && has_controls { CONTROLS } else { 0 } - 14;
        let at = self.film.as_ref().map_or(0, |f| f.position_ms());
        if let Some(now) = subtitles::at(&self.subtitles, at).filter(|_| self.with_subtitles) {
            for line in now.text.rsplit('\n').take(4) {
                let (w, h) = (Font::Title.width(line).min(stage.w - 40), Font::Title.height());
                let r = Rect::new(stage.x + (stage.w - w) / 2 - 10, bottom - h - 6, w + 20, h + 6);
                ui.canvas.round_alpha(r, 5, BLACK, 170);
                ui.canvas.centered(r.inset(3), line, Font::Title, WHITE);
                bottom = r.y;
            }
        }
        if !self.message.is_empty() {
            let r = Rect::new(stage.x + 12, stage.y + 12, (Font::Ui.width(&self.message) + 24).min(stage.w - 24), 32);
            ui.canvas.round_alpha(r, 6, BLACK, 190);
            ui.canvas.label(r.inset(8), &self.message, Font::Ui, 0xFB_BF24);
        }
        if has_controls {
            self.controls(ui, controls, at, is_playing);
        } else {
            ui.cursor(ui.area, Cursor::Hidden);
        }
        if ui.full && is_playing && has_controls {
            ui.wake_in(self.shown_until.saturating_sub(time_ms()).clamp(TICK_MS, SHOWN_MS));
        }
    }

    /// Where the picture is, as large as it can be.
    fn fitted(&self, stage: Rect) -> Rect {
        // Pictures come smaller, so the film says better what shape it has.
        let (w, h) = self.film.as_ref().and_then(|f| f.size()).filter(|s| s.0 > 0 && s.1 > 0).map_or(self.size, |s| (s.0 as i32, s.1 as i32));
        let (w, h) = (w.clamp(1, 16_384) as i64, h.clamp(1, 16_384) as i64);
        let (sw, sh) = (stage.w as i64, stage.h as i64);
        let (w, h) = if sw * h <= sh * w { (sw, sw * h / w) } else { (sh * w / h, sh) };
        let (w, h) = (w.max(1) as i32, h.max(1) as i32);
        Rect::new(stage.x + (stage.w - w) / 2, stage.y + (stage.h - h) / 2, w, h)
    }

    fn controls(&mut self, ui: &mut Ui, area: Rect, at: u64, is_playing: bool) {
        match ui.full {
            true => ui.canvas.round_alpha(area, 0, 0x0B_0F19, 200),
            false => ui.canvas.fill(area, 0x0B_0F19),
        }
        let p = Places::of(area);
        let length = self.film.as_ref().and_then(|f| f.length_ms()).filter(|l| *l > 0);

        let line = Rect::new(p.bar.x, p.bar.y + 8, p.bar.w, 6);
        ui.canvas.round(line, 3, 0x33_3E50);
        if let Some(all) = length {
            let under = |x: i32| all * (x - line.x).clamp(0, line.w) as u64 / line.w.max(1) as u64;
            match ui.event {
                Event::Down { x, .. } if ui.pressed(p.bar).is_some() => self.dragged = Some(under(x)),
                Event::Drag { x, .. } if self.dragged.is_some() => self.dragged = Some(under(x)),
                Event::Up => {
                    if let Some(to) = self.dragged.take() {
                        self.go_to(to);
                    }
                }
                _ => {}
            }
            let w = (line.w as u64 * self.dragged.unwrap_or(at).min(all) / all) as i32;
            ui.canvas.round(Rect::new(line.x, line.y, w.max(6), 6), 3, ACCENT);
            ui.canvas.circle(line.x + w, line.y + 3, 7, WHITE);
        }

        let square = |r: Rect, side: i32| Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side);
        for (r, is_next) in [(p.back, false), (p.next, true)] {
            let s = square(r, 14);
            for y in 0..s.h {
                let long = (2 * y.min(s.h - 1 - y) + 1) * 11 / s.h;
                let x = if is_next { s.x } else { s.right() - long };
                ui.canvas.fill(Rect::new(x, s.y + y, long.max(1), 1), LIGHT);
            }
            ui.canvas.fill(Rect::new(if is_next { s.right() - 2 } else { s.x }, s.y, 2, s.h), LIGHT);
        }
        let s = square(p.play, 20);
        if is_playing {
            ui.canvas.fill(Rect::new(s.x + 3, s.y + 1, 5, 18), LIGHT);
            ui.canvas.fill(Rect::new(s.x + 12, s.y + 1, 5, 18), LIGHT);
        } else {
            ui.canvas.play_sign(Rect::new(s.x + 3, s.y, 17, 20), LIGHT);
        }
        // A loudspeaker, with a line through it if it is off.
        let (x, y) = (p.speaker.x + 10, p.speaker.y + 17);
        ui.canvas.fill(Rect::new(x, y - 3, 4, 7), LIGHT);
        (0..7).for_each(|i| ui.canvas.fill(Rect::new(x + 4 + i, y - 3 - i, 1, 7 + 2 * i), LIGHT));
        if self.muted || self.volume == 0 {
            (0..18).for_each(|i| ui.canvas.fill(Rect::new(x - 2 + i, y - 9 + i, 2, 2), 0xF4_3F5E));
        }
        if p.volume.w > 0 {
            let line = Rect::new(p.volume.x, p.volume.y + 15, p.volume.w, 4);
            ui.canvas.round(line, 2, 0x33_3E50);
            let w = line.w * self.loudness() as i32 / 100;
            ui.canvas.round(Rect::new(line.x, line.y, w.max(4), 4), 2, LIGHT);
            ui.canvas.circle(line.x + w, line.y + 2, 5, LIGHT);
        }
        let from = p.volume.right() + 14;
        let times = format!("{} / {}", clock(self.dragged.unwrap_or(at)), length.map_or("-".into(), clock));
        ui.canvas.label(Rect::new(from, p.play.y, p.list.x - from, p.play.h), &times, Font::Ui, DIM);

        let s = square(p.list, 16);
        for i in 0..3 {
            ui.canvas.fill(Rect::new(s.x, s.y + 2 + i * 5, 2, 2), LIGHT);
            ui.canvas.fill(Rect::new(s.x + 5, s.y + 2 + i * 5, 11, 2), LIGHT);
        }
        let color = if self.subtitles.is_empty() { 0x47_5569 } else if self.with_subtitles { ACCENT } else { LIGHT };
        ui.canvas.outline(Rect::new(p.texts.x + 6, p.texts.y + 6, 30, 22), 5, color);
        ui.canvas.centered(p.texts, "CC", Font::Ui, color);
        let s = square(p.full, 16);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            ui.canvas.fill(Rect::new(s.x + x * 10, s.y + y * 14, 6, 2), LIGHT);
            ui.canvas.fill(Rect::new(s.x + x * 14, s.y + y * 10, 2, 6), LIGHT);
        }

        match () {
            _ if ui.pressed(p.play).is_some() => self.play_or_pause(),
            _ if ui.pressed(p.back).is_some() => self.next(-1),
            _ if ui.pressed(p.next).is_some() => self.next(1),
            _ if ui.pressed(p.speaker).is_some() => self.set_volume(self.volume as i32, !self.muted),
            _ if ui.pressed(p.volume).is_some() => {
                if let Event::Down { x, .. } = ui.event {
                    self.set_volume((x - p.volume.x) * 100 / p.volume.w.max(1), false);
                }
            }
            _ if ui.pressed(p.texts).is_some() => self.with_subtitles = !self.with_subtitles,
            _ if ui.pressed(p.full).is_some() => ui.set_full(!ui.full),
            _ if ui.pressed(p.list).is_some() => {
                ui.set_full(false);
                self.stop();
            }
            _ => {}
        }
    }
}

/// Whether what happens now happens there.
trait Here {
    fn contains_event(&self, ui: &Ui) -> bool;
}

impl Here for Rect {
    fn contains_event(&self, ui: &Ui) -> bool {
        matches!(ui.event, Event::Down { x, y, .. } if self.contains(x, y))
    }
}

impl App for Videos {
    fn frame(&mut self, ui: &mut Ui) {
        if ui.event != Event::None {
            self.step(ui);
            if let Some(k) = ui.key() {
                self.keys(ui, k);
            }
            if ui.event == Event::Focus && self.current.is_none() {
                self.films.clear();
                collect(FOLDER, MAX_DEPTH, &mut self.films);
                self.selected = self.selected.min(self.films.len().saturating_sub(1));
            }
        }
        match self.current {
            Some(i) => {
                ui.set_title(self.films.get(i).map_or("Videos", |f| file_name(f)));
                self.show(ui);
            }
            None => {
                ui.set_title("Videos");
                self.list(ui);
            }
        }
        // Whatever the user did, the film has to begin with it.
        if self.film.is_some() && !matches!(ui.event, Event::None | Event::Tick) {
            ui.wake_in(1);
        }
    }

    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, from: &Received) {
        match (&mut self.film, cap) {
            (Some(film), cap) => film.says(data, cap, from.sender),
            (None, Some(cap)) => drop(cap.close()),
            _ => {}
        }
        if !self.step(ui) {
            ui.is_unchanged();
        }
    }

    fn moved(&mut self, _: &mut Ui, at: Option<(i32, i32)>) -> bool {
        let was_hidden = time_ms() >= self.shown_until;
        if at.is_some() {
            self.shown_until = time_ms() + SHOWN_MS;
        }
        was_hidden && at.is_some()
    }
}
