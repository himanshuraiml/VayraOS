//! `websound`: loads and plays an `<audio>` or `<video>` of a page. Started by the Browser only; it
//! has no access to files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_media::stream::{Feed, Placing};
use vayra_media::Source;
use vayra_user::http::{self, Download, Extras, Url};
use vayra_user::media::{order, pair, report, PIECES, UNKNOWN};
use vayra_user::movie::Film;
use vayra_user::*;

entry!(main);

/// What is kept of the file, in blocks.
const BLOCK: usize = 64 << 10;
const MAX_KEPT: usize = 48 << 20;
/// To jump over less than this, it is quicker to read on.
const NEAR: u64 = 256 << 10;
/// While it is heard: how often it gets more, and how often the Browser is told the time.
const FILL_MS: u64 = 100;
const TELL_MS: u64 = 250;
/// Without news it looks this often whether the Browser is still there.
const LOOK_MS: u64 = 30_000;
/// Servers end connections that nobody uses.
const TRIES: usize = 3;

/// Of a film in pieces: what is kept of its pictures at most, and of its sound.
const MAX_PIECES: usize = 128 << 20;
const MAX_HEARD: usize = 12 << 20;
const MAX_FEEDS: usize = 8;
const MAX_RANGES: usize = 60;

/// A file from the web.
struct Remote {
    /// `None` if all of it is there.
    url: Option<Url>,
    extras: Extras,
    size: u64,
    /// Blocks with their numbers, and when they were last used.
    blocks: BTreeMap<u64, (Vec<u8>, u64)>,
    uses: u64,
    most: usize,
    /// The server can begin anywhere.
    ranges: bool,
    open: Option<(Download, u64)>,
    /// From the place in `open` on.
    part: Vec<u8>,
}

/// Where a server says that something is.
struct Moved(String);

impl Remote {
    fn of(data: &[u8]) -> Self {
        let blocks = data.chunks(BLOCK).enumerate().map(|(i, b)| (i as u64, (b.to_vec(), 0))).collect();
        Self { url: None, extras: Extras::default(), size: data.len() as u64, blocks, uses: 0, most: usize::MAX, ranges: false, open: None, part: Vec::new() }
    }

    fn new(url: Url, extras: Extras) -> Result<Result<Self, Moved>, String> {
        let most = MAX_KEPT.min(free_memory() as usize / 4) / BLOCK;
        let mut remote = Self { url: Some(url), extras, size: 0, blocks: BTreeMap::new(), uses: 0, most: most.max(8), ranges: true, open: None, part: Vec::new() };
        let first = remote.ask(0)?;
        if let Some(to) = first.moved() {
            return Ok(Err(Moved(to.into())));
        }
        let size = if first.head.status == 206 { first.head.whole } else { first.length };
        remote.ranges = first.head.status == 206;
        remote.open = Some((first, 0));
        match size {
            Some(size) => remote.size = size,
            None => {
                // The decoders have to know where it ends.
                while remote.next()? {
                    if remote.blocks.len() > remote.most {
                        return Err("it does not say how long it is, or does not end".into());
                    }
                }
                remote.size = remote.blocks.values().map(|b| b.0.len() as u64).sum();
                remote.url = None;
            }
        }
        Ok(Ok(remote))
    }

    fn ask(&self, from: u64) -> Result<Download, String> {
        let url = self.url.as_ref().ok_or("the file ends too early")?;
        let mut extras = self.extras.clone();
        if self.ranges {
            extras.headers.push(("Range".into(), format!("bytes={from}-")));
        }
        let answer = http::ask(url, None, false, &extras)?;
        let fits = match answer.head.status {
            _ if answer.moved().is_some() => from == 0,
            206 => answer.head.first == Some(from),
            200 => from == 0,
            _ => false,
        };
        if fits { Ok(answer) } else { Err(format!("{}: the server answered {}", url.host, answer.head.status)) }
    }

    /// Reads one more block from the connection. `false` at the end.
    fn next(&mut self) -> Result<bool, String> {
        let Some((download, at)) = &mut self.open else { return Ok(false) };
        let mut ended = false;
        while self.part.len() < BLOCK && !ended {
            match download.next()? {
                Some(data) => self.part.extend_from_slice(&data),
                None => ended = true,
            }
        }
        if self.part.is_empty() {
            self.open = None;
            return Ok(false);
        }
        let rest = self.part.split_off(self.part.len().min(BLOCK));
        let block = core::mem::replace(&mut self.part, rest);
        let number = *at / BLOCK as u64;
        *at += block.len() as u64;
        self.uses += 1;
        self.blocks.insert(number, (block, self.uses));
        if self.url.is_some() && self.size > 0 {
            while self.blocks.len() > self.most {
                // The beginning is often needed again.
                let oldest = self.blocks.iter().filter(|b| *b.0 != 0 && *b.0 != number).min_by_key(|b| b.1 .1).map(|b| *b.0);
                match oldest {
                    Some(n) => drop(self.blocks.remove(&n)),
                    None => break,
                }
            }
        }
        Ok(true)
    }

    /// Makes sure that this block is there.
    fn fetch(&mut self, number: u64) -> Result<(), String> {
        let wanted = number * BLOCK as u64;
        let mut tries = 0;
        while !self.blocks.contains_key(&number) {
            let place = self.open.as_ref().map(|o| o.1);
            let result = match place {
                Some(at) if at <= wanted && (!self.ranges || wanted - at <= NEAR) => self.next(),
                _ => {
                    let from = if self.ranges { wanted } else { 0 };
                    self.part.clear();
                    self.ask(from).map(|d| {
                        self.open = Some((d, from));
                        true
                    })
                }
            };
            match result {
                Ok(true) => {}
                // Shorter than the server said.
                Ok(false) => return Err("the file ends too early".into()),
                Err(e) => {
                    self.open = None;
                    tries += 1;
                    if tries >= TRIES {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }
}

impl Source for Remote {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        if at >= self.size {
            return Ok(Vec::new());
        }
        let number = at / BLOCK as u64;
        self.fetch(number)?;
        self.uses += 1;
        let Some(block) = self.blocks.get_mut(&number) else { return Err("there is not enough memory".into()) };
        block.1 = self.uses;
        match block.0.get((at % BLOCK as u64) as usize..) {
            Some(data) if !data.is_empty() => Ok(data.to_vec()),
            _ => Err("the file ends too early".into()),
        }
    }
}

/// What the scripts of a page hand over (`MediaSource`).
struct Pieces {
    feeds: BTreeMap<u32, Feed>,
    length: Option<u64>,
    ended: bool,
    /// Bytes of its pictures, by the memory that there was.
    most: usize,
    /// What was told last, and where it was told to go.
    state: u8,
    place: u64,
}

impl Pieces {
    fn new() -> Self {
        Self { feeds: BTreeMap::new(), length: None, ended: false, most: MAX_PIECES.min(free_memory() as usize / 4), state: 0, place: 0 }
    }

    fn most(&self, feed: &Feed) -> usize {
        if feed.pictures().is_some() { self.most } else { MAX_HEARD.min(self.most) }
    }

    /// Sends what became of an order.
    fn tell(&self, id: u32, order: &str, wrong: &str, to: Cap) -> Result<(), SysError> {
        let Some(feed) = self.feeds.get(&id) else { return Ok(()) };
        let ranges: Vec<String> = feed.ranges().iter().take(MAX_RANGES).map(|(from, end)| format!("{from}-{end}")).collect();
        let room = self.most(feed).saturating_sub(feed.bytes());
        let wrong: String = wrong.chars().take(200).collect();
        to.send(&[&[report::FED], format!("{id}\0{order}\0{room}\0{}\0{wrong}", ranges.join(",")).as_bytes()].concat())
    }

    /// An [`order::FEED`]. `at`: what is played now, in microseconds. `None`: it makes no sense.
    fn take(&mut self, content: &[u8], at: u64, to: Cap) -> Option<Result<(), SysError>> {
        let mut parts = content.splitn(8, |b| *b == 0);
        let mut next = || core::str::from_utf8(parts.next()?).ok();
        let (what, id, order) = (next()?, next()?, next()?);
        let id = id.parse().unwrap_or(0);
        match what {
            "length" => {
                self.length = next()?.parse().ok();
                return Some(Ok(()));
            }
            "end" => {
                self.ended = next()? == "1";
                self.feeds.values_mut().for_each(|f| f.end(self.ended));
                return Some(Ok(()));
            }
            "add" if self.feeds.len() < MAX_FEEDS => {
                self.feeds.insert(id, Feed::new(next()? == "1"));
                return Some(Ok(()));
            }
            "drop" => {
                self.feeds.remove(&id);
                return Some(Ok(()));
            }
            _ => {}
        }
        let most = self.feeds.get(&id).map(|f| self.most(f))?;
        let feed = self.feeds.get_mut(&id)?;
        match what {
            "change" => feed.change(next()? == "1"),
            "abort" => feed.restart(),
            "remove" => {
                feed.remove(next()?.parse().ok()?, next()?.parse().unwrap_or(u64::MAX));
                return Some(self.tell(id, order, "", to));
            }
            "append" => {
                let placing = Placing { offset: next()?.parse().ok()?, from: next()?.parse().ok()?, to: next()?.parse().unwrap_or(u64::MAX), in_sequence: next()? == "1" };
                // Whether it is the last part stands together with the bytes.
                let (is_last, data) = parts.next()?.split_first()?;
                let mut result = feed.append(data, &placing);
                feed.make_room(at, most);
                if result.is_ok() && feed.bytes() > most.saturating_mul(2) {
                    result = Err("there is not enough memory".into());
                }
                feed.end(self.ended);
                if *is_last == b'1' || result.is_err() {
                    return Some(self.tell(id, order, result.err().as_deref().unwrap_or(""), to));
                }
            }
            _ => {}
        }
        Some(Ok(()))
    }

    /// As soon as it is known what all of them contain.
    fn film(&self) -> Option<Result<Film<Remote>, String>> {
        let all: Vec<&Feed> = self.feeds.values().collect();
        let length = self.length.or_else(|| all.iter().filter_map(|f| f.length()).max());
        (!all.is_empty() && all.iter().all(|f| f.is_known())).then(|| Film::of_stream(&all, Remote::of(&[]), length))
    }

    /// Where there is hardly any room, what was played makes some.
    fn tidy(&mut self, at: u64, to: Cap) -> Result<(), SysError> {
        let mut better = Vec::new();
        for (id, feed) in &mut self.feeds {
            let most = if feed.pictures().is_some() { self.most } else { MAX_HEARD.min(self.most) };
            let before = feed.bytes();
            if before > most / 8 * 7 {
                feed.make_room(at, most / 8 * 6);
                if feed.bytes() < before {
                    better.push(*id);
                }
            }
        }
        better.into_iter().try_for_each(|id| self.tell(id, "0", "", to))
    }
}

fn main(_: u64) -> u32 {
    let (Some(to), Some(address), Some(state)) = (env::console(), env::args().get(1), env::take_state()) else { return 1 };
    let Some((extras, data)) = state.split_first_chunk::<4>().and_then(|(len, rest)| rest.split_at_checked(u32::from_le_bytes(*len) as usize)) else { return 1 };
    let Some(extras) = Extras::decode(extras) else { return 1 };
    match run(address, extras, data, to) {
        Ok(()) => 0,
        Err(e) => {
            let words: Vec<u8> = e.bytes().take(500).collect();
            let _ = to.send(&[&[report::FAILED], &words[..]].concat());
            1
        }
    }
}

fn run(address: &str, extras: Extras, data: &[u8], to: Cap) -> Result<(), String> {
    let gone = |e: SysError| format!("{e:?}");
    let both = endpoint().map_err(gone)?;
    let inbox = both.restrict(Rights::READ).map_err(gone)?;
    let theirs = both.restrict(Rights::WRITE).map_err(gone)?;
    both.close().map_err(gone)?;
    to.send_with(&[report::HELLO], theirs).map_err(gone)?;
    theirs.close().map_err(gone)?;

    let mut pieces = (address == PIECES).then(Pieces::new);
    let mut film = if pieces.is_some() {
        None
    } else if data.is_empty() {
        let url = Url::parse(address).ok_or("this is not a valid address")?;
        match Remote::new(url, extras)? {
            Ok(file) => Some(Film::open(file, None)?),
            Err(Moved(address)) => {
                let words: Vec<u8> = address.bytes().take(4000).collect();
                return to.send(&[&[report::MOVED], &words[..]].concat()).map_err(gone);
            }
        }
    } else {
        Some(Film::open(Remote::of(data), None)?)
    };
    // What is said before there is a film: whether it plays, how loud and how large it is.
    let (mut plays, mut volume, mut size) = (false, 100, None);
    // Length and size, as they were told.
    let mut known = None;
    let (mut told, mut looked) = (0, time_ms());
    let mut ended = false;
    // The Browser has not looked at the last picture yet.
    let mut unseen = false;
    loop {
        if film.is_none() {
            if let Some(new) = pieces.as_ref().and_then(Pieces::film) {
                let mut new = new?;
                new.set_volume(volume)?;
                if let Some((w, h)) = size {
                    new.set_size(w, h);
                }
                if let Some(ms) = pieces.as_ref().map(|p| p.place).filter(|p| *p > 0) {
                    new.seek_ms(ms)?;
                }
                new.play(plays)?;
                film = Some(new);
            }
        }
        if let Some(film) = &mut film {
            let now = Some((film.length_ms().unwrap_or(UNKNOWN), film.size().unwrap_or((0, 0))));
            if known != now {
                known = now;
                let (length, (w, h)) = now.unwrap_or_default();
                to.send(&[&[report::READY], &length.to_le_bytes()[..], &w.to_le_bytes(), &h.to_le_bytes()].concat()).map_err(gone)?;
            }
            if let Some(why) = film.lacks.take() {
                let words: Vec<u8> = why.bytes().take(500).collect();
                to.send(&[&[report::LACKS], &words[..]].concat()).map_err(gone)?;
            }
        }
        let playing = film.as_ref().is_some_and(Film::playing);
        let wait = match film.as_ref().and_then(Film::next_in) {
            Some(ms) if playing && !unseen => ms.min(FILL_MS),
            _ if playing => FILL_MS,
            _ => LOOK_MS,
        };
        let mut buf = [0; MAX_MESSAGE];
        let mut news = false;
        let reports = film.as_ref().and_then(Film::reports).unwrap_or(inbox);
        match receive_any(inbox, reports, &mut buf, Wait::Ms(wait)) {
            Ok((r, true)) => match (&mut film, r.cap) {
                (Some(film), cap) => film.says(&buf[..r.len], cap, r.sender),
                (None, Some(cap)) => drop(cap.close()),
                _ => {}
            },
            Ok((r, false)) => {
                let feed = Some(&buf[..r.len]).filter(|m| m.first() == Some(&order::FEED)).and_then(|m| scripts::read_bytes(m, r.cap));
                if let Some(cap) = r.cap {
                    let _ = cap.close();
                }
                news = true;
                match buf[..r.len] {
                    [order::FEED, ..] => {
                        news = false;
                        if let (Some((_, content)), Some(pieces)) = (feed, &mut pieces) {
                            let at = film.as_ref().map_or(pieces.place, Film::position_ms).saturating_mul(1000);
                            let was_ended = pieces.ended;
                            pieces.take(&content, at, to).unwrap_or(Ok(())).map_err(gone)?;
                            if let Some(film) = &mut film {
                                if pieces.length.is_some() {
                                    film.set_length(pieces.length);
                                }
                                if was_ended && !pieces.ended {
                                    // It may have been at the end already.
                                    film.seek_ms(at / 1000)?;
                                }
                            }
                        }
                    }
                    [order::PLAY, on] => {
                        plays = on == 1;
                        if let Some(film) = &mut film {
                            if on == 1 && core::mem::take(&mut ended) {
                                film.seek_ms(0)?;
                            }
                            film.play(on == 1)?;
                        }
                    }
                    [order::SEEK, ref ms @ ..] => {
                        ended = false;
                        let ms = ms.first_chunk().map_or(0, |b| u64::from_le_bytes(*b));
                        if let Some(pieces) = &mut pieces {
                            (pieces.place, pieces.state) = (ms, 0);
                        }
                        if let Some(film) = &mut film {
                            film.seek_ms(ms)?;
                        }
                    }
                    [order::VOLUME, percent] => {
                        volume = percent;
                        if let Some(film) = &mut film {
                            film.set_volume(percent)?;
                        }
                    }
                    [order::SEEN] => (unseen, news) = (false, false),
                    [order::SIZE, ref wanted @ ..] => {
                        news = false;
                        size = pair(wanted);
                        if let (Some((w, h)), Some(film)) = (size, &mut film) {
                            film.set_size(w, h);
                        }
                    }
                    _ => news = false,
                }
            }
            Err(SysError::TimedOut) => {}
            Err(_) => return Ok(()),
        }
        if !playing && time_ms() >= looked + LOOK_MS {
            looked = time_ms();
            if to.try_send(&[0]) == Err(SysError::Closed) {
                return Ok(());
            }
        }
        let Some(film) = &mut film else { continue };
        let goes_on = film.tick()?;
        if let Some(pieces) = &mut pieces {
            let state = film.ready();
            if core::mem::replace(&mut pieces.state, state) != state {
                to.send(&[&[report::STATE, state], &pieces.place.to_le_bytes()[..]].concat()).map_err(gone)?;
                news |= film.playing();
            }
        }
        if !unseen {
            if let Some(picture) = film.picture() {
                let (w, h) = picture.size;
                match to.try_send_with(&[&[report::PICTURE], &w.to_le_bytes()[..], &h.to_le_bytes()].concat(), picture.pixels) {
                    Ok(()) => unseen = true,
                    Err(SysError::Closed) => return Ok(()),
                    Err(_) => {}
                }
            }
        }
        if film.playing() && !goes_on {
            film.play(false)?;
            ended = true;
            to.send(&[report::ENDED]).map_err(gone)?;
        } else if news || film.playing() && time_ms() >= told + TELL_MS {
            told = time_ms();
            let how = if film.stalled() { 2 } else { film.playing() as u8 };
            to.send(&[&[report::TIME], &film.position_ms().to_le_bytes()[..], &[how]].concat()).map_err(gone)?;
            if let Some(pieces) = &mut pieces {
                pieces.tidy(film.position_ms().saturating_mul(1000), to).map_err(gone)?;
            }
        }
    }
}
