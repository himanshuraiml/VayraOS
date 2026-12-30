//! Music: plays the MP3, AAC, FLAC, OGG, Opus and WAV files in the documents.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vayra_media::Source;
use vayra_user::files::{self, file_name, full_path, join, Chosen, Kind};
use vayra_user::gfx::{mix, Font, Rect, WHITE};
use vayra_user::pictures;
use vayra_user::sound::{is_sound, tags, File, Player, Tags};
use vayra_user::thread;
use vayra_user::ui::{self, key, App, Event, Field, MenuItem, Ui};
use vayra_user::windows;
use vayra_user::*;

entry!(main);

const FOLDER: &str = "/Documents";
const MAX_SONGS: usize = 1000;
/// Folders within folders that are looked at.
const MAX_DEPTH: usize = 5;
const ROW: i32 = 32;
/// Cover art square inside the bottom player bar (kept large enough for crisp art).
const COVER: usize = 80;
/// Cap on embedded cover image decoding.
const MAX_PIXELS: usize = 4_000_000;
/// Time budget per frame when reading tags of visible rows.
const READ_MS: u64 = 30;
/// How often the player buffer is topped up while playing (it holds ~1 s).
const FILL_MS: u64 = 200;
/// Steps of the position slider: fine enough for long films.
const FINE: i32 = 10_000;
const CHOSEN_READ: usize = 64 * 1024;
const SPACE_KEY: i32 = 57;

#[derive(Clone)]
struct Song {
    path: String,
    chosen: Option<Arc<Chosen>>,
}

enum SongSource {
    File(File),
    Chosen(Arc<Chosen>),
}

impl Source for SongSource {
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

struct Music {
    songs: Vec<Song>,
    /// Cached `(title, artist)` tags for rows once read.
    names: Vec<Option<(String, String)>>,
    /// Cached duration in seconds once a song has been opened.
    lengths: Vec<Option<u64>>,
    /// Indices into `songs` matching the current search query.
    filtered: Vec<usize>,
    search: Field,
    want_search_focus: bool,
    more_open: bool,
    /// Decoded album art for the active song.
    cover: Option<Vec<u32>>,
    album: String,
    /// Active song index into `songs`.
    current: Option<usize>,
    /// Highlighted row index into `filtered`.
    selected: usize,
    player: Option<Player<SongSource>>,
    volume: u8,
    muted: bool,
    pos_held: bool,
    dragged: i32,
    vol_held: bool,
    first: usize,
    visible: usize,
    message: String,
}

fn main(_: u64) -> u32 {
    let mut app = Music {
        songs: Vec::new(),
        names: Vec::new(),
        lengths: Vec::new(),
        filtered: Vec::new(),
        search: Field::new(""),
        want_search_focus: false,
        more_open: false,
        cover: None,
        album: String::new(),
        current: None,
        selected: 0,
        player: None,
        volume: 100,
        muted: false,
        pos_held: false,
        dragged: 0,
        vol_held: false,
        first: 0,
        visible: 1,
        message: String::new(),
    };
    app.refresh();
    if let Some(path) = env::args().get(1).map(|a| full_path(a)) {
        let at = app.songs.iter().position(|s| s.path == path).unwrap_or_else(|| {
            app.songs.insert(0, Song { path, chosen: None });
            app.names.insert(0, None);
            app.lengths.insert(0, None);
            0
        });
        app.rebuild_filter();
        app.start(at);
        app.first = at.saturating_sub(3);
    }
    ui::run("music", (520, 440), None, &mut app)
}

fn collect(folder: &str, depth: usize, songs: &mut Vec<Song>) {
    for e in files::list(folder).unwrap_or_default() {
        let path = join(folder, &e.name);
        match e.stat.kind {
            Kind::Dir if depth > 0 => collect(&path, depth - 1, songs),
            Kind::File if is_sound(&e.name) && songs.len() < MAX_SONGS => {
                songs.push(Song { path, chosen: None });
            }
            _ => {}
        }
    }
}

fn title(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.').map_or(name, |n| n.0)
}

fn folder_of(path: &str) -> &str {
    let rel = path.strip_prefix(FOLDER).unwrap_or(path);
    rel.rsplit_once('/').map_or("", |f| f.0).trim_start_matches('/')
}

fn names_from(path: &str, about: Tags) -> (String, String) {
    (if about.title.is_empty() { title(path).into() } else { about.title }, about.artist)
}

fn read_tags(song: &Song) -> Tags {
    match &song.chosen {
        Some(c) => vayra_media::tags(&mut SongSource::Chosen(c.clone())),
        None => tags(&song.path),
    }
}

fn open_source(song: &Song) -> Result<SongSource, String> {
    match &song.chosen {
        Some(c) => Ok(SongSource::Chosen(c.clone())),
        None => File::open(&song.path).map(SongSource::File),
    }
}

fn clock(seconds: u64) -> String {
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|word| {
        fields.iter().any(|f| f.to_lowercase().contains(word))
    })
}

impl Music {
    fn refresh(&mut self) {
        let cur_path = self.current.and_then(|i| self.songs.get(i)).map(|s| s.path.clone());
        let kept_chosen: Vec<Song> = self.songs.iter().filter(|s| s.chosen.is_some()).cloned().collect();
        self.songs.clear();
        collect(FOLDER, MAX_DEPTH, &mut self.songs);
        for extra in kept_chosen {
            if !self.songs.iter().any(|s| s.path == extra.path) && self.songs.len() < MAX_SONGS {
                self.songs.push(extra);
            }
        }
        self.names = alloc::vec![None; self.songs.len()];
        self.lengths = alloc::vec![None; self.songs.len()];
        self.current = cur_path.and_then(|p| self.songs.iter().position(|s| s.path == p));
        self.rebuild_filter();
    }

    fn rebuild_filter(&mut self) {
        let query = self.search.text.clone();
        let prev_song = self.filtered.get(self.selected).copied();
        self.filtered.clear();
        for (i, song) in self.songs.iter().enumerate() {
            let folder = folder_of(&song.path);
            let file = file_name(&song.path);
            let (name, artist) = self.names.get(i).and_then(|n| n.as_ref()).map_or((title(&song.path), ""), |n| (&n.0, &n.1));
            if matches_query(&query, &[name, file, artist, folder]) {
                self.filtered.push(i);
            }
        }
        self.selected = prev_song
            .and_then(|idx| self.filtered.iter().position(|&x| x == idx))
            .unwrap_or(0)
            .min(self.filtered.len().saturating_sub(1));
        self.first = self.first.min(self.filtered.len().saturating_sub(self.visible));
    }

    fn loudness(&self) -> u8 {
        if self.muted { 0 } else { self.volume }
    }

    fn set_volume(&mut self, volume: i32, muted: bool) {
        self.volume = volume.clamp(0, 100) as u8;
        self.muted = muted;
        let loud = self.loudness();
        self.with_player(|p| p.set_volume(loud));
    }

    fn start(&mut self, at: usize) {
        self.player = None; // Stop the previous player first so only one plays.
        self.pos_held = false;
        self.message.clear();
        self.current = (at < self.songs.len()).then_some(at);
        let Some(song) = self.songs.get(at).cloned() else { return };
        if let Some(pos) = self.filtered.iter().position(|&i| i == at) {
            self.selected = pos;
            self.first = ui::scroll_to(self.first, self.visible, pos);
        }
        let mut about = read_tags(&song);
        // Decode album art on a thread because image decoders need a larger stack.
        let picture = core::mem::take(&mut about.picture);
        let solid = |pixels: Vec<u32>| pixels.into_iter().map(|p| p | 0xFF00_0000).collect();
        let unpack = move || pictures::decode(&picture, MAX_PIXELS).flatten().map(|p| solid(p.covering(COVER, COVER)));
        self.cover = thread::spawn(unpack).ok().and_then(|t| t.join());
        self.album.clone_from(&about.album);
        self.names[at] = Some(names_from(&song.path, about));

        let loud = self.loudness();
        let started = open_source(&song)
            .and_then(|src| vayra_media::Sound::open_with(src, &opus::start).map_err(|e| format!("{}: {e}", song.path)))
            .and_then(Player::of)
            .and_then(|mut p| {
                p.set_volume(loud)?;
                p.play(true)?;
                Ok(p)
            });
        match started {
            Ok(p) => {
                if let Some(len) = p.length() {
                    self.lengths[at] = Some(len);
                }
                self.player = Some(p);
            }
            Err(e) => self.message = e,
        }
    }

    fn with_player<T>(&mut self, what: impl FnOnce(&mut Player<SongSource>) -> Result<T, String>) -> Option<T> {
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
        } else if let Some(&song_idx) = self.filtered.get(self.selected) {
            self.start(song_idx);
        } else if !self.songs.is_empty() {
            self.start(0);
        }
    }

    fn next(&mut self, by: isize) {
        let Some(cur) = self.current else {
            if let Some(&first) = self.filtered.first() {
                self.start(first);
            }
            return;
        };
        if let Some(pos) = self.filtered.iter().position(|&i| i == cur) {
            let to = pos.saturating_add_signed(by);
            if let Some(&song_idx) = self.filtered.get(to) {
                self.start(song_idx);
            }
        } else {
            let to = cur.saturating_add_signed(by);
            if to < self.songs.len() {
                self.start(to);
            }
        }
    }

    fn seek_by(&mut self, seconds: i64) {
        self.with_player(|p| p.seek(p.position().saturating_add_signed(seconds)));
    }

    fn open_file(&mut self) {
        if windows::choose().is_err() {
            self.message = "Could not open the file chooser".into();
        }
    }

    fn keys(&mut self, k: ui::Key) {
        match k.shortcut() {
            Some(b'o') => return self.open_file(),
            Some(b'f') => {
                self.want_search_focus = true;
                return;
            }
            _ => {}
        }
        let last = self.filtered.len().saturating_sub(1);
        match (k.code, k.char.to_ascii_lowercase()) {
            (SPACE_KEY, _) => self.play_or_pause(),
            (key::ENTER, _) => {
                if let Some(&idx) = self.filtered.get(self.selected) {
                    self.start(idx);
                }
            }
            (key::UP, _) => self.selected = self.selected.saturating_sub(1),
            (key::DOWN, _) => self.selected = (self.selected + 1).min(last),
            (key::LEFT, _) => self.seek_by(-10),
            (key::RIGHT, _) => self.seek_by(10),
            (key::PAGE_UP, _) => self.next(-1),
            (key::PAGE_DOWN, _) => self.next(1),
            (_, 'm') if !k.ctrl() => self.set_volume(self.volume as i32, !self.muted),
            _ => return,
        }
        self.first = ui::scroll_to(self.first, self.visible, self.selected);
    }

    fn top_bar(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        let bar_h = if ui.area.h < 260 { 44 } else { 48 };
        let bar = area.cut_top(bar_h);
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

        let pad = if bar.w < 320 { 8 } else { 12 };
        let btn = 32;
        let more_r = Rect::new(bar.right() - pad - btn, bar.y + (bar_h - btn) / 2, btn, btn);
        let open_shown = bar.w >= 320;
        let open_r = Rect::new(more_r.x - 4 - btn, more_r.y, btn, btn);
        let right_edge = if open_shown { open_r.x - 8 } else { more_r.x - 8 };
        let search_w = (right_edge - (bar.x + pad)).max(60);
        let search_r = Rect::new(bar.x + pad, bar.y + (bar_h - 32) / 2, search_w, 32);

        if self.more_open {
            let items = [
                MenuItem { label: "Open file  Ctrl+O", icon: Some("open"), enabled: true, checked: false, line: false },
                MenuItem { label: "Show Documents folder", icon: Some("files"), enabled: true, checked: false, line: false },
                MenuItem { label: "Refresh library", icon: Some("refresh"), enabled: true, checked: false, line: false },
                MenuItem { label: "Mute  M", icon: Some("volume-off"), enabled: true, checked: self.muted, line: true },
                MenuItem { label: "Volume up", icon: Some("volume"), enabled: self.volume < 100 || self.muted, checked: false, line: false },
                MenuItem { label: "Volume down", icon: Some("volume-low"), enabled: self.volume > 0 && !self.muted, checked: false, line: false },
            ];
            if let Some(pick) = ui.menu((more_r.right(), more_r.bottom() + 4), &items) {
                self.more_open = false;
                match pick {
                    Some(0) => self.open_file(),
                    Some(1) => {
                        let _ = windows::launch("files", &[FOLDER]);
                    }
                    Some(2) => self.refresh(),
                    Some(3) => self.set_volume(self.volume as i32, !self.muted),
                    Some(4) => self.set_volume(self.volume as i32 + 10, false),
                    Some(5) => self.set_volume(self.volume as i32 - 10, false),
                    _ => {}
                }
            }
        }

        if self.want_search_focus {
            ui.focus_search(Some(search_r));
            self.want_search_focus = false;
        }
        let was_focused = ui.is_search_focused(search_r);
        let search_changed = ui.search(search_r, &mut self.search, "Search songs");
        let is_focused = ui.is_search_focused(search_r);
        // `ui.search` leaves key events in place; hold them so typing never controls the list.
        if (was_focused || is_focused) && matches!(ui.event, Event::Key(_)) {
            ui.hold_event();
        }
        if search_changed {
            self.rebuild_filter();
        }

        if open_shown && ui.icon_button(open_r, "open", "Open file  Ctrl+O", true, false) {
            self.open_file();
        }
        if ui.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
        }
    }

    fn list(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        self.visible = (area.h / ROW).max(1) as usize;
        let total = self.filtered.len();
        ui::scroll(ui, &mut self.first, self.visible, total);

        // Read tags lazily for visible rows so opening a large library stays responsive.
        let until = time_ms().saturating_add(READ_MS);
        for &song_idx in self.filtered.iter().skip(self.first).take(self.visible) {
            if self.names[song_idx].is_some() {
                continue;
            }
            if time_ms() > until {
                ui.wake_in(10);
                break;
            }
            let tags = read_tags(&self.songs[song_idx]);
            self.names[song_idx] = Some(names_from(&self.songs[song_idx].path, tags));
        }

        let mut chosen = None;
        for row_i in 0..self.visible {
            let vis_idx = self.first + row_i;
            let Some(&song_idx) = self.filtered.get(vis_idx) else { break };
            let r = Rect::new(area.x, area.y + row_i as i32 * ROW, area.w, ROW);
            let is_selected = vis_idx == self.selected;
            let is_current = self.current == Some(song_idx);
            let next_selected = vis_idx + 1 == self.selected;
            ui.row(r, is_selected);
            if !is_selected && !next_selected && vis_idx + 1 < total {
                let sep_x = r.x + 40;
                ui.canvas.fill(Rect::new(sep_x, r.bottom() - 1, (r.right() - 12 - sep_x).max(0), 1), t.line);
            }
            match ui.pressed(r) {
                Some(2) => chosen = Some((vis_idx, song_idx, true)),
                Some(_) => chosen = Some((vis_idx, song_idx, false)),
                None => {}
            }

            // Track number or playing sign.
            let num_r = Rect::new(r.x + 8, r.y, 26, ROW);
            if is_current {
                let icon = if self.player.as_ref().is_some_and(Player::playing) { "play" } else { "pause" };
                ui.canvas.symbol(Rect::new(num_r.x + 8, num_r.y + (ROW - 12) / 2, 12, 12), icon, t.accent, t.accent);
            } else {
                let num = format!("{}", vis_idx + 1);
                let nw = Font::Small.width(&num);
                ui.canvas.label(Rect::new(num_r.right() - nw - 2, num_r.y, nw + 2, ROW), &num, Font::Small, t.muted);
            }

            let song = &self.songs[song_idx];
            let (name, artist) = self.names[song_idx].as_ref().map_or((title(&song.path), ""), |n| (&n.0, &n.1));
            let len_text = self.lengths[song_idx].map(clock).unwrap_or_default();
            let mut right_edge = r.right() - 12;
            if !len_text.is_empty() && r.w >= 260 {
                let lw = Font::Small.width(&len_text);
                ui.canvas.label(Rect::new(right_edge - lw, r.y, lw, ROW), &len_text, Font::Small, t.muted);
                right_edge -= lw + 12;
            }
            let side_src = if artist.is_empty() { folder_of(&song.path) } else { artist };
            if !side_src.is_empty() && r.w >= 340 {
                let max_side = (r.w / 3).min((right_edge - (r.x + 120)).max(0));
                if max_side > 28 {
                    let sw = Font::Small.width(side_src).min(max_side);
                    ui.canvas.label(Rect::new(right_edge - sw, r.y, sw, ROW), side_src, Font::Small, t.muted);
                    right_edge -= sw + 12;
                }
            }
            let title_x = r.x + 40;
            let title_w = (right_edge - title_x).max(20);
            let title_color = if is_current { t.accent } else { t.text };
            ui.canvas.label(Rect::new(title_x, r.y, title_w, ROW), name, Font::Ui, title_color);
        }

        if let Some((vis_idx, song_idx, play)) = chosen {
            self.selected = vis_idx;
            if play {
                self.start(song_idx);
            }
        }
        ui.scrollbar(area, self.first, self.visible, total);
    }

    fn round_play_button(&mut self, ui: &mut Ui, r: Rect, playing: bool) -> bool {
        let t = ui.theme;
        let over = ui.is_over(r);
        let fill = if over { mix(WHITE, t.button, 28) } else { t.button };
        let rad = r.w.min(r.h) / 2;
        ui.canvas.circle(r.x + r.w / 2, r.y + r.h / 2, rad, fill);
        let side = (r.w.min(r.h) / 2).clamp(14, 18);
        let off = if playing { 0 } else { 1 };
        let icon_r = Rect::new(r.x + (r.w - side) / 2 + off, r.y + (r.h - side) / 2, side, side);
        ui.canvas.symbol(icon_r, if playing { "pause" } else { "play" }, WHITE, WHITE);
        ui.pressed(r).is_some()
    }

    fn player_bar(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let bar_bg = if t.is_light() { t.sidebar } else { t.raised };
        // Soft upward edge so the bar reads as raised above the list in all four themes.
        for (dy, a) in [(4, 6), (3, 10), (2, 16), (1, 24)] {
            ui.canvas.round_alpha(Rect::new(area.x, area.y - dy, area.w, 1), 0, 0, a);
        }
        ui.canvas.fill(area, bar_bg);
        ui.canvas.fill(Rect::new(area.x, area.y, area.w, 1), t.line);

        let side_pad = if area.w < 320 { 12 } else { 16 };
        let pad_y = if area.h < 90 { 6 } else { 8 };
        let inner = Rect::new(area.x + side_pad, area.y + pad_y, (area.w - 2 * side_pad).max(0), (area.h - 2 * pad_y).max(0));

        let cover_s = if area.w >= 340 && area.h >= 92 {
            COVER as i32
        } else if area.w >= 300 {
            48.min(inner.h)
        } else {
            0
        };
        let mut right = inner;
        if cover_s > 0 {
            let cover_r = Rect::new(inner.x, inner.y + (inner.h - cover_s) / 2, cover_s, cover_s);
            if let Some(cover) = &self.cover {
                ui.canvas.picture(cover_r, cover, COVER as i32, COVER as i32);
                ui.canvas.round_corners(cover_r, 8, bar_bg);
            } else {
                ui.canvas.round_gradient(cover_r, 8, 0xFB_7185, 0xE1_1D48);
                let sym = (cover_s / 2).clamp(20, 40);
                ui.canvas.symbol(Rect::new(cover_r.x + (cover_s - sym) / 2, cover_r.y + (cover_s - sym) / 2, sym, sym), "music", WHITE, WHITE);
            }
            right = Rect::new(cover_r.right() + 12, inner.y, (inner.right() - cover_r.right() - 12).max(0), inner.h);
        }

        let (name, artist) = self
            .current
            .and_then(|c| self.names.get(c)?.clone())
            .unwrap_or_else(|| (String::from("Not playing"), String::new()));
        let by = [&*artist, &*self.album]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("  \u{2022}  ");

        let play_s = if area.h < 90 { 34 } else { 38 };
        let step_s = 30;
        let show_vol = right.w >= 340;
        let vol_w = if show_vol { 114 } else { 0 };
        let transport_w = step_s + 4 + play_s + 4 + step_s;
        let controls_w = transport_w + if show_vol { 12 + vol_w } else { 0 };

        let top_h = (right.h - 30).max(34);
        let top = Rect::new(right.x, right.y, right.w, top_h);
        let title_w = (top.w - controls_w - 8).max(40);
        let playing = self.player.as_ref().is_some_and(Player::playing);
        let can_prev = self.current.is_some_and(|c| {
            self.filtered.iter().position(|&i| i == c).map_or(c > 0, |p| p > 0)
        });
        let can_next = self.current.is_some_and(|c| {
            self.filtered.iter().position(|&i| i == c).map_or(c + 1 < self.songs.len(), |p| p + 1 < self.filtered.len())
        });

        // Song title and artist/album.
        let sub_h = if !by.is_empty() && top.h >= 38 { Font::Small.height() } else { 0 };
        let stack_h = Font::Strong.height() + sub_h;
        let ty = top.y + (top.h - stack_h) / 2;
        ui.canvas.label(Rect::new(top.x, ty, title_w, Font::Strong.height()), &name, Font::Strong, t.text);
        if sub_h > 0 {
            ui.canvas.label(Rect::new(top.x, ty + Font::Strong.height(), title_w, sub_h), &by, Font::Small, t.muted);
        }

        // Transport controls (previous, large round play/pause, next).
        let tx = top.right() - controls_w;
        let prev_r = Rect::new(tx, top.y + (top.h - step_s) / 2, step_s, step_s);
        let play_r = Rect::new(prev_r.right() + 4, top.y + (top.h - play_s) / 2, play_s, play_s);
        let next_r = Rect::new(play_r.right() + 4, top.y + (top.h - step_s) / 2, step_s, step_s);

        if ui.icon_button(prev_r, "previous", "Previous  PageUp", can_prev, false) {
            self.next(-1);
        }
        if self.round_play_button(ui, play_r, playing) {
            self.play_or_pause();
        }
        if ui.icon_button(next_r, "next", "Next  PageDown", can_next, false) {
            self.next(1);
        }

        if show_vol {
            let vx = next_r.right() + 12;
            let mute_r = Rect::new(vx, top.y + (top.h - 28) / 2, 28, 28);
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
            let vol_r = Rect::new(mute_r.right() + 4, top.y + (top.h - 24) / 2, 76, 24);
            let _ = ui.slider(vol_r, &mut vol_val, &mut self.vol_held);
            if vol_val != old_vol {
                self.set_volume(vol_val, false);
            }
        }

        // Bottom row: time played, position slider, time remaining.
        let pos_row = Rect::new(right.x, right.bottom() - 26, right.w, 26);
        let (at_ms, len_ms) = self.player.as_ref().map_or((0, None), |p| (p.position_ms(), p.length_ms()));
        let played_w = 38;
        let left_w = 44;
        let slider_r = Rect::new(pos_row.x + played_w, pos_row.y + 1, (pos_row.w - played_w - left_w).max(24), 24);

        if let Some(all_ms) = len_ms.filter(|&l| l > 0) {
            if !self.pos_held {
                self.dragged = (at_ms.min(all_ms) as u128 * FINE as u128 / all_ms as u128) as i32;
            }
            let shown_ms = if self.pos_held {
                (all_ms as u128 * self.dragged.clamp(0, FINE) as u128 / FINE as u128) as u64
            } else {
                at_ms.min(all_ms)
            };
            let remain = all_ms.saturating_sub(shown_ms) / 1000;
            ui.canvas.label(Rect::new(pos_row.x, pos_row.y, played_w - 4, pos_row.h), &clock(shown_ms / 1000), Font::Small, t.muted);
            let rem_text = format!("-{}", clock(remain));
            let rw = Font::Small.width(&rem_text);
            ui.canvas.label(Rect::new(pos_row.right() - rw, pos_row.y, rw, pos_row.h), &rem_text, Font::Small, t.muted);
            if ui.fine_slider(slider_r, &mut self.dragged, FINE, &mut self.pos_held) {
                let to_ms = (all_ms as u128 * self.dragged.clamp(0, FINE) as u128 / FINE as u128) as u64;
                self.with_player(|p| p.seek_ms(to_ms));
            }
        } else {
            if self.player.is_some() {
                ui.canvas.label(Rect::new(pos_row.x, pos_row.y, played_w - 4, pos_row.h), &clock(at_ms / 1000), Font::Small, t.muted);
            }
            let track = Rect::new(slider_r.x + 10, slider_r.y + slider_r.h / 2 - 3, (slider_r.w - 20).max(1), 6);
            ui.canvas.round(track, 3, t.border);
        }
    }
}

impl App for Music {
    fn chosen(&mut self, ui: &mut Ui, file: Chosen) {
        let path = file.path.clone();
        let chosen = Arc::new(file);
        let at = if let Some(pos) = self.songs.iter().position(|s| s.path == path) {
            self.songs[pos].chosen = Some(chosen);
            pos
        } else {
            self.songs.insert(0, Song { path, chosen: Some(chosen) });
            self.names.insert(0, None);
            self.lengths.insert(0, None);
            0
        };
        self.search.text.clear();
        self.rebuild_filter();
        self.start(at);
        ui.wake_in(0);
    }

    fn frame(&mut self, ui: &mut Ui) {
        if ui.event != Event::None {
            if self.player.as_ref().is_some_and(Player::playing) && self.with_player(Player::fill) == Some(false) {
                let next = self.current.and_then(|c| {
                    let pos = self.filtered.iter().position(|&i| i == c)?;
                    self.filtered.get(pos + 1).copied()
                }).or_else(|| self.current.map(|c| c + 1).filter(|&n| n < self.songs.len()));
                if let Some(at) = next {
                    self.start(at);
                } else {
                    self.player = None;
                }
            }
        }
        if self.player.as_ref().is_some_and(Player::playing) {
            ui.wake_in(FILL_MS);
        }

        let t = ui.theme;
        let mut area = ui.area;
        let bar_h = if area.h < 260 { 80 } else { 96 };
        let bottom = area.cut_bottom(bar_h);

        self.top_bar(ui, &mut area);
        if let Some(k) = ui.key() {
            self.keys(k);
        }

        if !self.message.is_empty() {
            let banner = area.cut_bottom(30);
            ui.canvas.fill(banner, t.sidebar);
            ui.canvas.fill(Rect::new(banner.x, banner.y, banner.w, 1), t.line);
            ui.canvas.symbol(Rect::new(banner.x + 12, banner.y + 7, 16, 16), "warning", t.amber, t.amber);
            ui.canvas.label(Rect::new(banner.x + 34, banner.y, (banner.w - 46).max(0), banner.h), &self.message, Font::Small, t.text);
        }

        if self.songs.is_empty() {
            if ui.empty(
                area,
                "music",
                "No music yet",
                "Put MP3, AAC, FLAC, OGG, Opus or WAV files in Documents, or open a file.",
                Some("Open file"),
            ) {
                self.open_file();
            }
        } else if self.filtered.is_empty() {
            if ui.empty(
                area,
                "search",
                "No matching songs",
                "Try a different search word.",
                Some("Clear search"),
            ) {
                self.search.text.clear();
                self.rebuild_filter();
            }
        } else {
            self.list(ui, area);
        }

        self.player_bar(ui, bottom);
    }
}
