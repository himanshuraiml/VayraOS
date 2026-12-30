//! Videos: plays films from the documents, with subtitles, also on the whole screen.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vayra_media::subtitles::{self, Subtitle};
use vayra_media::{Movie, Source};
use vayra_user::files::{self, file_name, full_path, join, Chosen, Kind};
use vayra_user::gfx::theme::theme;
use vayra_user::gfx::{Font, Rect, WHITE};
use vayra_user::movie::{self, is_film, Film, Pipe};
use vayra_user::sound::File;
use vayra_user::ui::{self, key, App, Event, Key, MenuItem, Tool, Ui};
use vayra_user::windows::{self, Cursor};
use vayra_user::*;

entry!(main);

const FOLDER: &str = "/Documents";
const MAX_FILMS: usize = 1000;
/// Folders within folders that are looked at.
const MAX_DEPTH: usize = 5;
const MAX_SUBTITLES: u64 = 4 << 20;
const ROW: i32 = 36;
/// How often the film advances while it plays.
const TICK_MS: u64 = 100;
/// Controls hide this long after the last mouse movement while playing.
const SHOWN_MS: u64 = 2500;
/// Time budget per frame for reading container lengths in the list view.
const READ_MS: u64 = 30;
/// Steps of the position slider: fine enough for long films.
const FINE: i32 = 10_000;
const CHOSEN_READ: usize = 64 * 1024;
const BLACK: u32 = 0;
const OVERLAY_BG: u32 = 0x0B_0F19;
const OVERLAY_LINE: u32 = 0x26_3044;
const AMBER: u32 = 0xFB_BF24;
const DIM: u32 = 0x94_A3B8;

#[derive(Clone)]
struct FilmItem {
    path: String,
    chosen: Option<Arc<Chosen>>,
}

enum MediaSource {
    File(File),
    Chosen(Arc<Chosen>),
}

impl Source for MediaSource {
    fn size(&self) -> u64 {
        match self {
            Self::File(f) => f.size(),
            Self::Chosen(c) => c.size,
        }
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        match self {
            Self::File(f) => f.read(at),
            Self::Chosen(c) => Ok(c.read(at, CHOSEN_READ)),
        }
    }
}

struct Videos {
    films: Vec<FilmItem>,
    /// Cached duration in milliseconds (`None` = not probed yet, `Some(None)` = unknown).
    lengths: Vec<Option<Option<u64>>>,
    grid: bool,
    current: Option<usize>,
    selected: usize,
    first: usize,
    visible: usize,
    film: Option<Film<MediaSource>>,
    pipe: Pipe,
    picture: Vec<u32>,
    size: (i32, i32),
    subtitles: Vec<Subtitle>,
    with_subtitles: bool,
    volume: u8,
    muted: bool,
    ended: bool,
    pos_held: bool,
    dragged: i32,
    vol_held: bool,
    more_open: bool,
    shown_until: u64,
    message: String,
}

fn main(_: u64) -> u32 {
    let Ok(pipe) = env::pipe() else { return 1 };
    let mut app = Videos {
        films: Vec::new(),
        lengths: Vec::new(),
        grid: false,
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
        pos_held: false,
        dragged: 0,
        vol_held: false,
        more_open: false,
        shown_until: 0,
        message: String::new(),
    };
    app.refresh();
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let at = app.films.iter().position(|f| f.path == path).unwrap_or_else(|| {
            app.films.insert(0, FilmItem { path, chosen: None });
            app.lengths.insert(0, None);
            0
        });
        app.start(at);
    }
    ui::run("video", (860, 520), Some(pipe.1), &mut app)
}

fn collect(folder: &str, depth: usize, films: &mut Vec<FilmItem>) {
    for e in files::list(folder).unwrap_or_default() {
        let path = join(folder, &e.name);
        match e.stat.kind {
            Kind::Dir if depth > 0 => collect(&path, depth - 1, films),
            Kind::File if is_film(&e.name) && films.len() < MAX_FILMS => {
                films.push(FilmItem { path, chosen: None });
            }
            _ => {}
        }
    }
}

fn open_source(item: &FilmItem) -> Result<MediaSource, String> {
    match &item.chosen {
        Some(c) => Ok(MediaSource::Chosen(c.clone())),
        None => File::open(&item.path).map(MediaSource::File),
    }
}

fn probe_length(item: &FilmItem) -> Option<u64> {
    let mut src = open_source(item).ok()?;
    Movie::open(&mut src).ok().flatten()?.length
}

fn load_subtitles(item: &FilmItem) -> Vec<Subtitle> {
    if item.chosen.is_some() {
        return Vec::new();
    }
    let path = &item.path;
    let stem = path.rsplit_once('.').map_or(path.as_str(), |p| p.0);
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

fn folder_of(path: &str) -> &str {
    path.strip_prefix(FOLDER).and_then(|p| p.rsplit_once('/')).map_or("", |p| p.0).trim_start_matches('/')
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        hours => format!("{hours}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

impl Videos {
    fn refresh(&mut self) {
        let kept_chosen: Vec<FilmItem> = self.films.iter().filter(|f| f.chosen.is_some()).cloned().collect();
        self.films.clear();
        collect(FOLDER, MAX_DEPTH, &mut self.films);
        for extra in kept_chosen {
            if !self.films.iter().any(|f| f.path == extra.path) && self.films.len() < MAX_FILMS {
                self.films.push(extra);
            }
        }
        self.lengths = alloc::vec![None; self.films.len()];
        self.selected = self.selected.min(self.films.len().saturating_sub(1));
    }

    fn start(&mut self, at: usize) {
        self.stop();
        let Some(item) = self.films.get(at).cloned() else { return };
        (self.current, self.selected) = (Some(at), at);
        self.shown_until = time_ms().saturating_add(SHOWN_MS);
        self.subtitles = load_subtitles(&item);
        let film = open_source(&item).and_then(|f| Film::open(f, Some(self.pipe)));
        match film {
            Ok(film) => {
                if let Some(len) = film.length_ms() {
                    self.lengths[at] = Some(Some(len));
                }
                self.film = Some(film);
                let volume = self.loudness();
                self.with_film(|f| f.set_volume(volume));
                self.with_film(|f| f.play(true));
            }
            Err(why) => self.message = why,
        }
    }

    fn stop(&mut self) {
        (self.film, self.current, self.ended) = (None, None, false);
        (self.pos_held, self.vol_held, self.more_open) = (false, false, false);
        (self.picture, self.size) = (Vec::new(), (0, 0));
        self.subtitles.clear();
        self.message.clear();
    }

    fn open_file(&mut self) {
        if windows::choose().is_err() {
            self.message = "Could not open the file chooser".into();
        }
    }

    fn with_film<T>(&mut self, what: impl FnOnce(&mut Film<MediaSource>) -> Result<T, String>) -> Option<T> {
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
        self.shown_until = time_ms().saturating_add(SHOWN_MS);
    }

    fn go_to(&mut self, ms: u64) {
        self.ended = false;
        self.with_film(|f| f.seek_ms(ms));
        self.shown_until = time_ms().saturating_add(SHOWN_MS);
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
            if k.shortcut() == Some(b'o') {
                return self.open_file();
            }
            let last = self.films.len().saturating_sub(1);
            let cols = if self.grid { self.grid_cols(ui.area.w - 24) } else { 1 };
            match k.code {
                key::ENTER => self.start(self.selected),
                key::UP => self.selected = self.selected.saturating_sub(cols),
                key::DOWN => self.selected = (self.selected + cols).min(last),
                key::LEFT if self.grid => self.selected = self.selected.saturating_sub(1),
                key::RIGHT if self.grid => self.selected = (self.selected + 1).min(last),
                _ => return,
            }
            self.first = ui::scroll_to(self.first, self.visible, if self.grid { self.selected / cols } else { self.selected });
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
        self.shown_until = time_ms().saturating_add(SHOWN_MS);
    }

    fn grid_cols(&self, width: i32) -> usize {
        ((width + 12) / 168).clamp(1, 8) as usize
    }

    fn probe_visible_lengths(&mut self, ui: &mut Ui, range: core::ops::Range<usize>) {
        let until = time_ms().saturating_add(READ_MS);
        for i in range.start..range.end.min(self.films.len()) {
            if self.lengths[i].is_some() {
                continue;
            }
            if time_ms() > until {
                ui.wake_in(10);
                break;
            }
            self.lengths[i] = Some(probe_length(&self.films[i]));
        }
    }

    fn list(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let mut area = ui.area;
        let tools = [
            Tool::Icon { icon: "open", name: "Open file  Ctrl+O", enabled: true, on: false },
            Tool::Line,
            Tool::Icon { icon: "list", name: "List view", enabled: true, on: !self.grid },
            Tool::Icon { icon: "grid", name: "Grid view", enabled: true, on: self.grid },
            Tool::Space,
            Tool::Icon { icon: "refresh", name: "Refresh", enabled: true, on: false },
        ];
        if let Some(hit) = ui.tools(&mut area, &tools) {
            match hit {
                0 => self.open_file(),
                2 => {
                    self.grid = false;
                    self.first = 0;
                }
                3 => {
                    self.grid = true;
                    self.first = 0;
                }
                5 => self.refresh(),
                _ => {}
            }
        }
        if !self.message.is_empty() {
            let banner = area.cut_top(30);
            ui.canvas.fill(banner, t.sidebar);
            ui.canvas.fill(Rect::new(banner.x, banner.bottom() - 1, banner.w, 1), t.line);
            ui.canvas.symbol(Rect::new(banner.x + 12, banner.y + 7, 16, 16), "warning", t.amber, t.amber);
            ui.canvas.label(Rect::new(banner.x + 34, banner.y, (banner.w - 46).max(0), banner.h), &self.message, Font::Small, t.text);
        }
        if self.films.is_empty() {
            let body = format!("Put WebM or MP4 files with {} into Documents, or open a file.", movie::supported_codecs());
            if ui.empty(area, "film", "No videos yet", &body, Some("Open file")) {
                self.open_file();
            }
            return;
        }
        let body = area.inset(6);
        if self.grid {
            self.draw_grid(ui, body);
        } else {
            self.draw_rows(ui, body);
        }
    }

    fn draw_rows(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        self.visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.films.len());
        self.probe_visible_lengths(ui, self.first..self.first + self.visible);
        let mut chosen = None;
        for (row_i, (i, item)) in self.films.iter().enumerate().skip(self.first).take(self.visible).enumerate() {
            let r = Rect::new(area.x, area.y + row_i as i32 * ROW, area.w, ROW);
            let is_sel = i == self.selected;
            let next_sel = i + 1 == self.selected;
            ui.row(r, is_sel);
            if !is_sel && !next_sel && i + 1 < self.films.len() {
                ui.canvas.fill(Rect::new(r.x + 42, r.bottom() - 1, (r.w - 54).max(0), 1), t.line);
            }
            chosen = ui.pressed(r).map(|clicks| (i, clicks)).or(chosen);
            let icon_bg = Rect::new(r.x + 10, r.y + (ROW - 24) / 2, 24, 24);
            ui.canvas.round(icon_bg, 6, t.accent_soft);
            ui.canvas.symbol(icon_bg.inset(4), "film", t.accent, t.accent);

            let mut right_edge = r.right() - 12;
            if let Some(ms) = self.lengths.get(i).copied().flatten().flatten() {
                let len_text = clock(ms);
                let lw = Font::Small.width(&len_text);
                ui.canvas.label(Rect::new(right_edge - lw, r.y, lw, ROW), &len_text, Font::Small, t.muted);
                right_edge -= lw + 12;
            }
            let folder = folder_of(&item.path);
            if !folder.is_empty() && r.w >= 340 {
                let fw = Font::Small.width(folder).min((r.w / 3).min((right_edge - r.x - 100).max(0)));
                if fw > 20 {
                    ui.canvas.label(Rect::new(right_edge - fw, r.y, fw, ROW), folder, Font::Small, t.muted);
                    right_edge -= fw + 12;
                }
            }
            let name_x = r.x + 44;
            ui.canvas.label(Rect::new(name_x, r.y, (right_edge - name_x).max(20), ROW), file_name(&item.path), Font::Ui, t.text);
        }
        if let Some((i, clicks)) = chosen {
            self.selected = i;
            if clicks > 1 {
                self.start(i);
            }
        }
        ui.scrollbar(area, self.first, self.visible, self.films.len());
    }

    fn draw_grid(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let inner = area.inset(6);
        let gap = 12;
        let cols = self.grid_cols(inner.w);
        let card_w = ((inner.w - gap * (cols as i32 - 1)) / cols as i32).max(110);
        let poster_h = (card_w * 9 / 16).clamp(56, 118);
        let card_h = poster_h + 44;
        let row_h = card_h + gap;
        let rows_total = self.films.len().div_ceil(cols);
        self.visible = (inner.h / row_h).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, rows_total);
        let first_item = self.first * cols;
        self.probe_visible_lengths(ui, first_item..first_item + self.visible * cols);

        let mut chosen = None;
        for row_i in 0..self.visible {
            let row = self.first + row_i;
            if row >= rows_total {
                break;
            }
            for col in 0..cols {
                let i = row * cols + col;
                let Some(item) = self.films.get(i) else { break };
                let x = inner.x + col as i32 * (card_w + gap);
                let y = inner.y + row_i as i32 * row_h;
                let card = Rect::new(x, y, card_w, card_h);
                let over = ui.is_over(card);
                let is_sel = i == self.selected;
                let bg = if is_sel { t.selection } else if over { t.hover } else { t.card };
                ui.canvas.round(card, 12, bg);
                if is_sel {
                    ui.canvas.outline(card, 12, t.accent);
                }
                chosen = ui.pressed(card).map(|clicks| (i, clicks)).or(chosen);

                let poster = Rect::new(card.x + 4, card.y + 4, card.w - 8, poster_h);
                ui.canvas.round_gradient(poster, 8, 0x1E_1B4B, 0x0F_172A);
                let sym = 32.min(poster.h - 12);
                ui.canvas.symbol(Rect::new(poster.x + (poster.w - sym) / 2, poster.y + (poster.h - sym) / 2, sym, sym), "film", 0xC4_B5FD, 0xC4_B5FD);
                if let Some(ms) = self.lengths.get(i).copied().flatten().flatten() {
                    let len_text = clock(ms);
                    let lw = Font::Small.width(&len_text) + 10;
                    let badge = Rect::new(poster.right() - lw - 6, poster.bottom() - 22, lw, 16);
                    ui.canvas.round_alpha(badge, 6, BLACK, 190);
                    ui.canvas.centered(badge, &len_text, Font::Small, WHITE);
                }
                let text_r = Rect::new(card.x + 8, poster.bottom() + 4, (card.w - 16).max(0), Font::Ui.height());
                ui.canvas.label(text_r, file_name(&item.path), Font::Ui, t.text);
                let folder = folder_of(&item.path);
                if !folder.is_empty() {
                    ui.canvas.label(Rect::new(text_r.x, text_r.bottom(), text_r.w, Font::Small.height()), folder, Font::Small, t.muted);
                }
            }
        }
        if let Some((i, clicks)) = chosen {
            self.selected = i;
            if clicks > 1 {
                self.start(i);
            }
        }
        ui.scrollbar(area, self.first, self.visible, rows_total);
    }

    fn floating_bar_rect(&self, stage: Rect) -> Rect {
        let bar_h = if stage.w < 380 { 74 } else { 80 };
        let bar_w = (stage.w - 32).clamp(200.min(stage.w - 8), 680);
        let x = stage.x + (stage.w - bar_w) / 2;
        let y = (stage.bottom() - 16 - bar_h).max(stage.y + 8);
        Rect::new(x, y, bar_w, bar_h)
    }

    fn top_bar_rect(&self, stage: Rect) -> Rect {
        let h = 36;
        let w = (stage.w - 24).max(80);
        if !self.message.is_empty() {
            return Rect::new(stage.x + 12, stage.y + 12, w, h);
        }
        let name = self.current.and_then(|c| self.films.get(c)).map_or("Videos", |f| file_name(&f.path));
        let want = (46 + Font::Strong.width(name) + 16).clamp(120, w);
        Rect::new(stage.x + 12, stage.y + 12, want, h)
    }

    fn show(&mut self, ui: &mut Ui) {
        let stage = ui.area;
        let is_playing = self.film.as_ref().is_some_and(Film::playing);
        let has_controls = !is_playing || self.pos_held || self.vol_held || self.more_open || time_ms() < self.shown_until;
        ui.follow_mouse();

        let bar_r = self.floating_bar_rect(stage);
        let top_r = self.top_bar_rect(stage);
        let show_top = has_controls || !self.message.is_empty();
        let on_chrome = (has_controls && bar_r.contains_event(ui)) || (show_top && top_r.contains_event(ui)) || self.more_open;

        if let (Some(clicks), false) = (ui.pressed(stage), on_chrome) {
            self.play_or_pause();
            if clicks == 2 {
                ui.set_full(!ui.full);
            }
        }

        let place = self.fitted(stage);
        if self.size.0 == 0 || !place.covers(stage) {
            ui.canvas.fill(stage, BLACK);
        }
        if let Some(film) = &mut self.film {
            film.set_size(place.w as u32, place.h as u32);
        }
        if self.size.0 > 0 {
            ui.canvas.picture(place, &self.picture, self.size.0, self.size.1);
        } else if self.message.is_empty() {
            let name = self.current.and_then(|c| self.films.get(c)).map_or("", |f| file_name(&f.path));
            ui.canvas.centered(stage, name, Font::Title, DIM);
        }

        let mut sub_bottom = if has_controls { bar_r.y - 12 } else { stage.bottom() - 24 };
        let at = self.film.as_ref().map_or(0, Film::position_ms);
        if let Some(now) = subtitles::at(&self.subtitles, at).filter(|_| self.with_subtitles) {
            for line in now.text.rsplit('\n').take(4) {
                let (w, h) = (Font::Title.width(line).min((stage.w - 40).max(40)), Font::Title.height());
                let r = Rect::new(stage.x + (stage.w - w) / 2 - 10, sub_bottom - h - 6, w + 20, h + 6);
                ui.canvas.round_alpha(r, 8, BLACK, 185);
                ui.canvas.centered(r.inset(3), line, Font::Title, WHITE);
                sub_bottom = r.y - 4;
            }
        }

        // Use a dark palette inside the dark translucent video bars even under Daylight theme.
        let saved_theme = ui.theme;
        if ui.theme.is_light() {
            ui.theme = theme(0);
        }
        if show_top && self.draw_top_bar(ui, top_r) {
            ui.theme = saved_theme;
            ui.wake_in(0);
            return;
        }
        if has_controls {
            self.draw_controls(ui, bar_r, at, is_playing);
        } else {
            ui.cursor(ui.area, Cursor::Hidden);
        }
        ui.theme = saved_theme;

        if is_playing && has_controls {
            ui.wake_in(self.shown_until.saturating_sub(time_ms()).clamp(TICK_MS, SHOWN_MS));
        }
    }

    /// Returns `true` when the user pressed Back to return to the library.
    fn draw_top_bar(&mut self, ui: &mut Ui, r: Rect) -> bool {
        ui.canvas.round_alpha(r, 12, OVERLAY_BG, 200);
        ui.canvas.outline(r, 12, OVERLAY_LINE);
        let back_r = Rect::new(r.x + 4, r.y + 2, 32, 32);
        if ui.icon_button(back_r, "chevron-left", "Back to list  Esc", true, false) {
            ui.set_full(false);
            self.stop();
            return true;
        }
        if !self.message.is_empty() {
            ui.canvas.symbol(Rect::new(back_r.right() + 6, r.y + 10, 16, 16), "warning", AMBER, AMBER);
            ui.canvas.label(Rect::new(back_r.right() + 28, r.y, (r.right() - back_r.right() - 40).max(0), r.h), &self.message, Font::Ui, AMBER);
        } else {
            let name = self.current.and_then(|c| self.films.get(c)).map_or("Videos", |f| file_name(&f.path));
            ui.canvas.label(Rect::new(back_r.right() + 6, r.y, (r.right() - back_r.right() - 18).max(0), r.h), name, Font::Strong, WHITE);
        }
        false
    }

    fn draw_controls(&mut self, ui: &mut Ui, bar: Rect, at_ms: u64, is_playing: bool) {
        let t = ui.theme;
        ui.canvas.round_alpha(bar, 18, OVERLAY_BG, 212);
        ui.canvas.outline(bar, 18, OVERLAY_LINE);

        let length = self.film.as_ref().and_then(Film::length_ms).filter(|&l| l > 0);
        let row1 = Rect::new(bar.x + 16, bar.y + 8, (bar.w - 32).max(40), 24);
        let time_w = 38;
        let slider_r = Rect::new(row1.x + time_w + 4, row1.y, (row1.w - 2 * time_w - 8).max(24), 24);

        if let Some(all_ms) = length {
            if !self.pos_held {
                self.dragged = (at_ms.min(all_ms) as u128 * FINE as u128 / all_ms as u128) as i32;
            }
            let shown_ms = if self.pos_held {
                (all_ms as u128 * self.dragged.clamp(0, FINE) as u128 / FINE as u128) as u64
            } else {
                at_ms.min(all_ms)
            };
            ui.canvas.label(Rect::new(row1.x, row1.y, time_w, row1.h), &clock(shown_ms), Font::Small, t.muted);
            let total_text = clock(all_ms);
            let tw = Font::Small.width(&total_text);
            ui.canvas.label(Rect::new(row1.right() - tw, row1.y, tw, row1.h), &total_text, Font::Small, t.muted);
            if ui.fine_slider(slider_r, &mut self.dragged, FINE, &mut self.pos_held) {
                let to_ms = (all_ms as u128 * self.dragged.clamp(0, FINE) as u128 / FINE as u128) as u64;
                self.go_to(to_ms);
            }
        } else {
            ui.canvas.label(Rect::new(row1.x, row1.y, time_w, row1.h), &clock(at_ms), Font::Small, t.muted);
            let track = Rect::new(slider_r.x + 10, slider_r.y + slider_r.h / 2 - 3, (slider_r.w - 20).max(1), 6);
            ui.canvas.round(track, 3, t.border);
        }

        let btn = 32;
        let row2_y = bar.bottom() - 8 - btn;
        let mut lx = bar.x + 12;
        let back10 = Rect::new(lx, row2_y, btn, btn);
        lx += btn + 4;
        let play_r = Rect::new(lx, row2_y, btn, btn);
        lx += btn + 4;
        let fwd10 = Rect::new(lx, row2_y, btn, btn);
        lx += btn + 8;

        if ui.icon_button(back10, "arrow-left", "Back 10 s  Left", self.film.is_some(), false) {
            self.go_by(-10);
        }
        let play_name = if is_playing { "Pause  Space" } else { "Play  Space" };
        if ui.icon_button(play_r, if is_playing { "pause" } else { "play" }, play_name, self.film.is_some(), false) {
            self.play_or_pause();
        }
        if ui.icon_button(fwd10, "arrow-right", "Forward 10 s  Right", self.film.is_some(), false) {
            self.go_by(10);
        }

        let mut rx = bar.right() - 12 - btn;
        let full_r = Rect::new(rx, row2_y, btn, btn);
        rx -= btn + 4;
        let more_r = Rect::new(rx, row2_y, btn, btn);
        rx -= 4;

        let cur = self.current.unwrap_or(0);
        let has_subs = !self.subtitles.is_empty();
        if self.more_open {
            let items = [
                MenuItem { label: "Previous video  P", icon: Some("previous"), enabled: cur > 0, checked: false, line: false },
                MenuItem { label: "Next video  N", icon: Some("next"), enabled: cur + 1 < self.films.len(), checked: false, line: false },
                MenuItem { label: "Subtitles  S", icon: Some("document"), enabled: has_subs, checked: has_subs && self.with_subtitles, line: true },
                MenuItem { label: "Mute  M", icon: Some("volume-off"), enabled: true, checked: self.muted, line: false },
                MenuItem { label: "Back to list  Esc", icon: Some("list"), enabled: true, checked: false, line: true },
            ];
            if let Some(pick) = ui.menu((more_r.right(), bar.y - 6), &items) {
                self.more_open = false;
                match pick {
                    Some(0) => self.next(-1),
                    Some(1) => self.next(1),
                    Some(2) => self.with_subtitles = !self.with_subtitles,
                    Some(3) => self.set_volume(self.volume as i32, !self.muted),
                    Some(4) => {
                        ui.set_full(false);
                        self.stop();
                        return;
                    }
                    _ => {}
                }
            }
        }

        if has_subs && rx - lx >= 40 {
            let cc_w = 38;
            let cc_r = Rect::new(rx - cc_w, row2_y, cc_w, btn);
            rx -= cc_w + 4;
            if ui.icon_button(cc_r, "document", "Subtitles  S", true, self.with_subtitles) {
                self.with_subtitles = !self.with_subtitles;
            }
        }
        if ui.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
        }
        let full_name = if ui.full { "Exit full screen  Esc" } else { "Full screen  F" };
        if ui.icon_button(full_r, "fit", full_name, true, ui.full) {
            ui.set_full(!ui.full);
        }

        if bar.w >= 430 && rx - lx >= 120 {
            let mute_r = Rect::new(lx + 4, row2_y, btn, btn);
            let vol_icon = if self.muted || self.volume == 0 {
                "volume-off"
            } else if self.volume < 45 {
                "volume-low"
            } else {
                "volume"
            };
            if ui.icon_button(mute_r, vol_icon, "Mute  M", true, self.muted) {
                self.set_volume(self.volume as i32, !self.muted);
            }
            let mut vol_val = self.loudness() as i32;
            let old_vol = vol_val;
            let vol_r = Rect::new(mute_r.right() + 4, row2_y + 4, 84, 24);
            let _ = ui.slider(vol_r, &mut vol_val, &mut self.vol_held);
            if vol_val != old_vol {
                self.set_volume(vol_val, false);
            }
        }
    }

    fn fitted(&self, stage: Rect) -> Rect {
        let (w, h) = self.film.as_ref().and_then(Film::size).filter(|s| s.0 > 0 && s.1 > 0).map_or(self.size, |s| (s.0 as i32, s.1 as i32));
        let (w, h) = (w.clamp(1, 16_384) as i64, h.clamp(1, 16_384) as i64);
        let (sw, sh) = (stage.w as i64, stage.h as i64);
        let (w, h) = if sw * h <= sh * w { (sw, sw * h / w) } else { (sh * w / h, sh) };
        let (w, h) = (w.max(1) as i32, h.max(1) as i32);
        Rect::new(stage.x + (stage.w - w) / 2, stage.y + (stage.h - h) / 2, w, h)
    }
}

trait Here {
    fn contains_event(&self, ui: &Ui) -> bool;
}

impl Here for Rect {
    fn contains_event(&self, ui: &Ui) -> bool {
        matches!(ui.event, Event::Down { x, y, .. } if self.contains(x, y))
    }
}

impl App for Videos {
    fn chosen(&mut self, ui: &mut Ui, file: Chosen) {
        let path = file.path.clone();
        let chosen = Arc::new(file);
        let at = if let Some(pos) = self.films.iter().position(|f| f.path == path) {
            self.films[pos].chosen = Some(chosen);
            pos
        } else {
            self.films.insert(0, FilmItem { path, chosen: Some(chosen) });
            self.lengths.insert(0, None);
            0
        };
        self.start(at);
        ui.wake_in(0);
    }

    fn frame(&mut self, ui: &mut Ui) {
        if ui.event != Event::None {
            self.step(ui);
            if let Some(k) = ui.key() {
                self.keys(ui, k);
            }
            if ui.event == Event::Focus && self.current.is_none() {
                self.refresh();
            }
        }
        match self.current {
            Some(i) => {
                ui.set_title(self.films.get(i).map_or("Videos", |f| file_name(&f.path)));
                self.show(ui);
            }
            None => {
                ui.set_title("Videos");
                self.list(ui);
            }
        }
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
        if self.current.is_none() {
            return false;
        }
        let playing = self.film.as_ref().is_some_and(Film::playing);
        let was_hidden = time_ms() >= self.shown_until;
        if at.is_some() {
            self.shown_until = time_ms().saturating_add(SHOWN_MS);
        }
        playing && was_hidden && at.is_some()
    }
}
