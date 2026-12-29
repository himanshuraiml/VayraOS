//! Sound and films of a page, seen from the Browser: for each element a program of its own
//! (`websound`) loads and plays it.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::http::Url;
use vayra_user::media::{order, Report};
use vayra_user::*;
use vayra_video::Codec;
use vayra_web::Document;

use crate::page::Picture;

/// Programs of one page at the same time.
pub const MAX_MEDIA: usize = 6;
const MAX_MOVED: usize = 10;
/// Pixels of a picture of a film.
const MAX_PIXELS: usize = 4096 * 2304;
/// Pieces of a film that wait until its program takes them, in bytes and in number.
const MAX_FED: usize = 64 << 20;
const MAX_FEEDS: usize = 1000;

pub struct Media {
    pub pid: u64,
    /// The number of its element.
    pub key: u32,
    pub url: Option<Url>,
    pub moved: usize,
    to: Option<Cap>,
    waiting: VecDeque<Vec<u8>>,
    /// Orders about pieces, all of which matter.
    pieces: VecDeque<Vec<u8>>,
    /// In milliseconds.
    pub length: Option<u64>,
    /// Where it was, and when.
    at: (u64, u64),
    pub playing: bool,
    /// It was asked to, but may still be loading.
    pub wants: bool,
    pub ready: bool,
    pub ended: bool,
    pub muted: bool,
    /// The film as it is now, and why it has no pictures or no sound.
    pub picture: Option<Picture>,
    pub lacks: Option<String>,
    /// How large it is shown.
    size: (i32, i32),
    volume: u8,
    used: u64,
}

impl Media {
    pub fn new(pid: u64, key: u32, url: Option<Url>) -> Self {
        Self {
            pid,
            key,
            url,
            moved: 0,
            to: None,
            waiting: VecDeque::new(),
            pieces: VecDeque::new(),
            length: None,
            at: (0, 0),
            playing: false,
            wants: false,
            ready: false,
            ended: false,
            muted: false,
            picture: None,
            lacks: None,
            size: (0, 0),
            volume: 100,
            used: time_ms(),
        }
    }

    /// The same from where its server says that it is; what was asked for still counts.
    pub fn move_to(&mut self, pid: u64, url: Url) -> bool {
        self.close();
        (self.pid, self.url, self.moved) = (pid, Some(url), self.moved + 1);
        self.size = (0, 0);
        self.moved <= MAX_MOVED
    }

    fn close(&mut self) {
        let _ = kill(self.pid);
        if let Some(cap) = self.to.take() {
            let _ = cap.close();
        }
    }

    pub fn end(mut self) {
        self.close();
    }

    fn order(&mut self, message: Vec<u8>) {
        // Only the newest of each kind matters.
        self.waiting.retain(|w| w[0] != message[0]);
        self.waiting.push_back(message);
        self.pump();
    }

    /// `true` if something is left to send.
    pub fn pump(&mut self) -> bool {
        let Some(to) = self.to else { return false };
        while let Some(message) = self.waiting.front() {
            if to.try_send(message) == Err(SysError::WouldBlock) {
                return true;
            }
            self.waiting.pop_front();
        }
        while let Some(piece) = self.pieces.front() {
            match scripts::send_bytes(to, order::FEED, piece, false) {
                Err(SysError::WouldBlock | SysError::NoMemory) => return true,
                _ => drop(self.pieces.pop_front()),
            }
        }
        false
    }

    /// `false`: more than there is room for.
    pub fn feed(&mut self, order: Vec<u8>) -> bool {
        self.used = time_ms();
        let held: usize = self.pieces.iter().map(Vec::len).sum();
        if self.pieces.len() >= MAX_FEEDS || held + order.len() > MAX_FED {
            return false;
        }
        self.pieces.push_back(order);
        self.pump();
        true
    }

    pub fn play(&mut self, on: bool) {
        (self.wants, self.used) = (on, time_ms());
        self.order(Vec::from([order::PLAY, on as u8]));
    }

    pub fn seek(&mut self, ms: u64) {
        self.at = (ms, time_ms());
        self.ended = false;
        self.order([&[order::SEEK], &ms.to_le_bytes()[..]].concat());
    }

    pub fn set_volume(&mut self, percent: u8) {
        self.volume = percent.min(100);
        self.order(Vec::from([order::VOLUME, if self.muted { 0 } else { self.volume }]));
    }

    /// Nothing can be heard of it, whatever it plays.
    pub fn is_silent(&self) -> bool {
        self.muted || self.volume == 0
    }

    /// How large it is on the screen: nobody has to make larger pictures.
    pub fn set_size(&mut self, w: i32, h: i32) {
        if core::mem::replace(&mut self.size, (w, h)) != (w, h) {
            self.order([&[order::SIZE], &(w.max(1) as u32).to_le_bytes()[..], &(h.max(1) as u32).to_le_bytes()].concat());
        }
    }

    /// Nothing about it is trusted.
    fn take(&mut self, w: usize, h: usize, pixels: Cap) -> Option<()> {
        let count = w.checked_mul(h).filter(|c| (1..=MAX_PIXELS).contains(c))?;
        let mut picture = self.picture.take().filter(|p| p.pixels.len() == count);
        if picture.is_none() && free_memory() < count as u64 * 4 + crate::LEAST_FREE {
            return None;
        }
        let picture = picture.get_or_insert_with(|| Picture { pixels: alloc::vec![0; count], w: 0, h: 0 });
        (picture.w, picture.h) = (w as i32, h as i32);
        let (at, size) = pixels.map_raw(false).ok()?;
        if count * 4 <= size {
            unsafe { core::ptr::copy_nonoverlapping(at as *const u32, picture.pixels.as_mut_ptr(), count) };
        }
        unsafe { unmap(at) }.ok()?;
        self.picture = Some(core::mem::replace(picture, Picture { pixels: Vec::new(), w: 0, h: 0 }));
        Some(())
    }

    pub fn mute(&mut self, on: bool) {
        self.muted = on;
        self.set_volume(self.volume);
    }

    /// Where it is now.
    pub fn position(&self) -> u64 {
        let since = if self.playing { time_ms().saturating_sub(self.at.1).min(1000) } else { 0 };
        (self.at.0 + since).min(self.length.unwrap_or(u64::MAX))
    }

    /// What the program says, for the scripts of the page. `cap`: how to reach it.
    pub fn says(&mut self, what: &Report, cap: Option<Cap>) -> Option<String> {
        match what {
            Report::Hello => {
                if let (Some(cap), None) = (cap, self.to) {
                    self.to = Some(cap);
                    self.pump();
                }
                None
            }
            Report::Ready(length, size) => {
                (self.length, self.ready) = (*length, true);
                let (w, h) = size.unwrap_or((0, 0));
                Some(format!("ready\0{}\0{w}\0{h}", length.map_or(String::new(), |l| format!("{l}"))))
            }
            Report::Picture(w, h) => {
                cap.and_then(|cap| self.take(*w as usize, *h as usize, cap));
                self.order(Vec::from([order::SEEN]));
                None
            }
            Report::Lacks(why) => {
                let why: String = why.chars().filter(|c| !c.is_control()).collect();
                println!("[page] is not complete: {why}");
                self.lacks = Some(why);
                None
            }
            Report::Time(ms, playing, waits) => {
                (self.at, self.playing) = ((*ms, time_ms()), *playing);
                self.ended &= !playing;
                Some(format!("time\0{ms}\0{}", if *waits { 2 } else { *playing as u8 }))
            }
            Report::Fed(text) => Some(format!("fed\0{text}")),
            Report::State(how, place) => Some(format!("state\0{how}\0{place}")),
            Report::Ended => {
                (self.playing, self.wants, self.ended) = (false, false, true);
                self.at.0 = self.length.unwrap_or(self.at.0);
                Some("ended".into())
            }
            Report::Failed(why) => Some(format!("failed\0{}", why.replace('\0', ""))),
            Report::Moved(_) => None,
        }
    }
}

/// The one of a page that is not heard and was used longest ago, to make room.
pub fn spare(all: &[Media]) -> Option<usize> {
    (0..all.len()).filter(|i| !all[*i].wants && !all[*i].playing).min_by_key(|i| all[*i].used)
}

/// Whether there is any use in loading something of this kind.
fn is_known(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    let without = [(Codec::H264, ["avc1", "avc3"]), (Codec::H265, ["hvc1", "hev1"])].into_iter().filter(|c| !c.0.is_here()).flat_map(|c| c.1);
    !["application/", "mpegurl"].into_iter().chain(without).any(|k| kind.contains(k))
}

/// The address of what an element plays, as the page says it.
pub fn address(doc: &Document, n: usize) -> Option<String> {
    let of = |n: usize| doc.attr(n, "src").map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let sources = || doc.nodes[n].children.iter().copied().filter(|c| doc.tag(*c) == "source");
    // What is only called MP4 can have pictures that cannot be shown.
    let kind = |c: &usize| doc.attr(*c, "type").unwrap_or("").trim();
    let known = || sources().filter(|c| is_known(kind(c)));
    of(n).or_else(|| known().filter(|c| kind(c) != "video/mp4").find_map(of)).or_else(|| known().find_map(of))
}

/// `1:05`
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}
