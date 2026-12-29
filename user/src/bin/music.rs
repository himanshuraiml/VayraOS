//! Music: plays the MP3, AAC, FLAC, OGG, Opus and WAV files in the documents.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::{file_name, full_path, join, Kind};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pictures;
use vayra_user::sound::{is_sound, tags, Player, Tags};
use vayra_user::thread;
use vayra_user::ui::{self, key, App, Event, Ui};
use vayra_user::*;

entry!(main);

const FOLDER: &str = "/Documents";
const MAX_SONGS: usize = 1000;
/// Folders within folders that are looked at.
const MAX_DEPTH: usize = 5;
const ROW: i32 = 32;
/// The picture of the music is this high and wide.
const COVER: usize = 118;
/// Of a picture in a file.
const MAX_PIXELS: usize = 4_000_000;
/// In one go, so that the window reacts while names are read.
const READ_MS: u64 = 30;
/// How often the player gets more. It has enough for a second.
const FILL_MS: u64 = 200;

struct Music {
    songs: Vec<String>,
    /// What each says about itself, once somebody saw it.
    names: Vec<Option<(String, String)>>,
    /// Of the one that is played.
    cover: Option<Vec<u32>>,
    album: String,
    /// The one that is played or paused.
    current: Option<usize>,
    selected: usize,
    player: Option<Player>,
    first: usize,
    visible: usize,
    message: String,
}

fn main(_: u64) -> u32 {
    let mut app = Music {
        songs: Vec::new(),
        names: Vec::new(),
        cover: None,
        album: String::new(),
        current: None,
        selected: 0,
        player: None,
        first: 0,
        visible: 1,
        message: String::new(),
    };
    collect(FOLDER, MAX_DEPTH, &mut app.songs);
    app.names.resize(app.songs.len(), None);
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let at = app.songs.iter().position(|s| *s == path);
        let at = at.unwrap_or_else(|| {
            app.songs.insert(0, path);
            app.names.insert(0, None);
            0
        });
        app.start(at);
        app.first = at.saturating_sub(3);
    }
    ui::run("music", (520, 440), None, &mut app)
}

fn collect(folder: &str, depth: usize, songs: &mut Vec<String>) {
    for e in files::list(folder).unwrap_or_default() {
        let path = join(folder, &e.name);
        match e.stat.kind {
            Kind::Dir if depth > 0 => collect(&path, depth - 1, songs),
            Kind::File if is_sound(&e.name) && songs.len() < MAX_SONGS => songs.push(path),
            _ => {}
        }
    }
}

fn title(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.').map_or(name, |n| n.0)
}

/// Title and artist to show.
fn names(path: &str, about: Tags) -> (String, String) {
    (if about.title.is_empty() { title(path).into() } else { about.title }, about.artist)
}

fn clock(seconds: u64) -> String {
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}

/// The text, shortened to fit.
fn fit(text: &str, font: Font, w: i32) -> String {
    if font.width(text) <= w {
        return text.into();
    }
    let mut short = String::from(text);
    while !short.is_empty() && font.width(&short) + font.width("...") > w {
        short.pop();
    }
    short + "..."
}

impl Music {
    fn start(&mut self, at: usize) {
        self.player = None; // First, so that only one is heard.
        self.message.clear();
        self.current = (at < self.songs.len()).then_some(at);
        let Some(path) = self.songs.get(at) else { return };
        self.selected = at;
        let mut about = tags(path);
        // Threads have the larger stack that this needs.
        let picture = core::mem::take(&mut about.picture);
        let solid = |pixels: Vec<u32>| pixels.into_iter().map(|p| p | 0xFF00_0000).collect();
        let unpack = move || pictures::decode(&picture, MAX_PIXELS).flatten().map(|p| solid(p.covering(COVER, COVER)));
        self.cover = thread::spawn(unpack).ok().and_then(|t| t.join());
        self.album.clone_from(&about.album);
        self.names[at] = Some(names(path, about));
        let path = &self.songs[at];
        let started = Player::open(path).and_then(|mut p| p.play(true).map(|_| p));
        match started {
            Ok(p) => self.player = Some(p),
            Err(e) => self.message = e,
        }
        self.first = ui::scroll_to(self.first, self.visible, at);
    }

    /// Does something with the player; if that fails, playing ends.
    fn with_player<T>(&mut self, what: impl FnOnce(&mut Player) -> Result<T, String>) -> Option<T> {
        match what(self.player.as_mut()?) {
            Ok(value) => Some(value),
            Err(e) => {
                self.message = e;
                self.player = None;
                None
            }
        }
    }

    fn play_or_pause(&mut self) {
        if self.player.is_some() {
            self.with_player(|p| p.play(!p.playing()));
        } else {
            self.start(self.selected);
        }
    }

    fn next(&mut self, by: isize) {
        let at = self.current.unwrap_or(0).saturating_add_signed(by);
        if at < self.songs.len() {
            self.start(at);
        }
    }

    fn seek_by(&mut self, seconds: i64) {
        self.with_player(|p| p.seek(p.position().saturating_add_signed(seconds)));
    }

    fn keys(&mut self, code: i32) {
        const SPACE: i32 = 57;
        let last = self.songs.len().saturating_sub(1);
        match code {
            SPACE => self.play_or_pause(),
            key::ENTER => self.start(self.selected),
            key::UP => self.selected = self.selected.saturating_sub(1),
            key::DOWN => self.selected = (self.selected + 1).min(last),
            key::LEFT => self.seek_by(-10),
            key::RIGHT => self.seek_by(10),
            key::PAGE_UP => self.next(-1),
            key::PAGE_DOWN => self.next(1),
            _ => return,
        }
        self.first = ui::scroll_to(self.first, self.visible, self.selected);
    }

    fn controls(&mut self, ui: &mut Ui, mut area: Rect) {
        let t = ui.theme;
        if let (Some(cover), true) = (&self.cover, area.w > 380) {
            let size = COVER as i32;
            ui.canvas.picture(Rect::new(area.x, area.y + 4, size, size), cover, size, size);
            area = Rect::new(area.x + size + 14, area.y, area.w - size - 14, area.h);
        }
        let line = area.cut_top(34);
        let (name, artist) = self.current.and_then(|c| self.names.get(c)?.clone()).unwrap_or(("Music".into(), String::new()));
        let name = fit(&name, Font::Title, line.w);
        ui.canvas.label(line, &name, Font::Title, t.text);
        let by = [&*artist, &*self.album].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("  \u{2022}  ");
        let x = line.x + Font::Title.width(&name) + 14;
        if self.current.is_some() && x < line.right() - 40 {
            ui.canvas.label(Rect::new(x, line.y + 2, line.right() - x, line.h), &fit(&by, Font::Ui, line.right() - x), Font::Ui, t.muted);
        }
        let bar = area.cut_top(26);
        let track = Rect::new(bar.x, bar.y + 8, bar.w, 8);
        let (at, length) = self.player.as_ref().map_or((0, None), |p| (p.position(), p.length()));
        ui.canvas.round(track, 4, t.card);
        if let Some(all) = length.filter(|l| *l > 0) {
            let w = (track.w as u64 * at.min(all) / all) as i32;
            ui.canvas.round(Rect::new(track.x, track.y, w.max(8), 8), 4, t.accent);
            if let (Event::Down { x, .. }, true) = (ui.event, ui.pressed(bar).is_some()) {
                let to = all * (x - track.x).max(0) as u64 / track.w.max(1) as u64;
                self.with_player(|p| p.seek(to));
            }
        }
        let times = area.cut_top(26);
        if self.player.is_some() {
            ui.muted(times.x, times.y, &clock(at));
            let all = length.map_or(String::new(), clock);
            ui.muted(times.right() - Font::Ui.width(&all), times.y, &all);
        }
        let row = area.cut_top(36);
        let x = row.x + (row.w - 272) / 2;
        let playing = self.player.as_ref().is_some_and(Player::playing);
        let current = self.current.unwrap_or(0);
        if ui.button(Rect::new(x, row.y, 84, 34), "Previous", current > 0) {
            self.next(-1);
        }
        let play = Rect::new(x + 94, row.y, 84, 34);
        if ui.main_button(play, if playing { "Pause" } else { "Play" }, 0x25_63EB) {
            self.play_or_pause();
        }
        if ui.button(Rect::new(x + 188, row.y, 84, 34), "Next", current + 1 < self.songs.len()) {
            self.next(1);
        }
    }

    fn list(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        self.visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.songs.len());
        // Only of those that are seen; some files are slow to read.
        let until = time_ms() + READ_MS;
        for i in self.first..(self.first + self.visible).min(self.songs.len()) {
            if self.names[i].is_some() {
                continue;
            }
            if time_ms() > until {
                ui.wake_in(10);
                break;
            }
            self.names[i] = Some(names(&self.songs[i], tags(&self.songs[i])));
        }
        let mut chosen = None;
        for (row, (i, path)) in self.songs.iter().enumerate().skip(self.first).take(self.visible).enumerate() {
            let r = Rect::new(area.x, area.y + row as i32 * ROW, area.w, ROW);
            match ui.pressed(r) {
                Some(2) => chosen = Some((i, true)),
                Some(_) => chosen = Some((i, false)),
                None => {}
            }
            if i == self.selected {
                ui.canvas.round(r.inset(2), 6, t.accent_soft);
            }
            let y = r.y + (ROW - Font::Ui.height()) / 2;
            if self.current == Some(i) {
                ui.canvas.circle(r.x + 14, r.y + ROW / 2, 4, t.accent);
            }
            // At the right who made it, or else where it is.
            let folder = path.strip_prefix(FOLDER).unwrap_or(path);
            let folder = folder.rsplit_once('/').map_or("", |f| f.0).trim_start_matches('/');
            let (name, artist) = self.names[i].as_ref().map_or((title(path), ""), |n| (&n.0, &n.1));
            let side = fit(if artist.is_empty() { folder } else { artist }, Font::Ui, r.w / 3);
            let side_w = Font::Ui.width(&side);
            ui.text(r.x + 28, y, &fit(name, Font::Ui, r.w - 60 - side_w));
            ui.muted(r.right() - 16 - side_w, y, &side);
        }
        if let Some((i, play)) = chosen {
            self.selected = i;
            if play {
                self.start(i);
            }
        }
        ui.scrollbar(area, self.first, self.visible, self.songs.len());
    }
}

impl App for Music {
    fn frame(&mut self, ui: &mut Ui) {
        if ui.event != Event::None {
            if self.player.as_ref().is_some_and(Player::playing) && self.with_player(Player::fill) == Some(false) {
                let next = self.current.map_or(0, |c| c + 1);
                if next < self.songs.len() {
                    self.start(next);
                } else {
                    self.player = None;
                }
            }
            if let Some(k) = ui.key() {
                self.keys(k.code);
            }
        }
        if self.player.as_ref().is_some_and(Player::playing) {
            ui.wake_in(FILL_MS);
        }
        let t = ui.theme;
        let mut area = ui.area;
        let mut top = area.cut_top(154);
        ui.canvas.fill(Rect::new(top.x, top.bottom() - 1, top.w, 1), t.border);
        top = top.inset(14);
        self.controls(ui, top);
        if !self.message.is_empty() {
            let line = area.cut_top(30);
            ui.canvas.label(Rect::new(line.x + 14, line.y, line.w - 28, 30), &self.message, Font::Ui, t.amber);
        }
        if self.songs.is_empty() {
            for text in ["No music here yet.", "Put MP3, AAC, FLAC, OGG, Opus or WAV files into Documents."] {
                let line = area.cut_top(28);
                ui.canvas.centered(line, text, Font::Ui, t.muted);
            }
            return;
        }
        self.list(ui, area.inset(6));
    }
}
