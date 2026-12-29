//! Sound of a page, seen from the Browser: for each element a program of its own (`websound`)
//! loads and plays it.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::http::Url;
use vayra_user::media::{order, Report};
use vayra_user::*;
use vayra_web::Document;

/// Programs of one page at the same time.
pub const MAX_MEDIA: usize = 6;
const MAX_MOVED: usize = 10;

pub struct Media {
    pub pid: u64,
    /// The number of its element.
    pub key: u32,
    pub url: Option<Url>,
    pub moved: usize,
    to: Option<Cap>,
    waiting: VecDeque<Vec<u8>>,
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
            length: None,
            at: (0, 0),
            playing: false,
            wants: false,
            ready: false,
            ended: false,
            muted: false,
            volume: 100,
            used: time_ms(),
        }
    }

    /// The same from where its server says that it is; what was asked for still counts.
    pub fn move_to(&mut self, pid: u64, url: Url) -> bool {
        self.close();
        (self.pid, self.url, self.moved) = (pid, Some(url), self.moved + 1);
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
        false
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
            Report::Ready(length) => {
                (self.length, self.ready) = (*length, true);
                Some(format!("ready\0{}", length.map_or(String::new(), |l| format!("{l}"))))
            }
            Report::Time(ms, playing) => {
                (self.at, self.playing) = ((*ms, time_ms()), *playing);
                self.ended &= !playing;
                Some(format!("time\0{ms}\0{}", *playing as u8))
            }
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
    !["webm", "opus", "application/", "mpegurl"].iter().any(|k| kind.contains(k))
}

/// The address of what an element plays, as the page says it.
pub fn address(doc: &Document, n: usize) -> Option<String> {
    let of = |n: usize| doc.attr(n, "src").map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let sources = || doc.nodes[n].children.iter().copied().filter(|c| doc.tag(*c) == "source");
    of(n).or_else(|| sources().filter(|c| is_known(doc.attr(*c, "type").unwrap_or(""))).find_map(of))
}

/// `1:05`
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}
