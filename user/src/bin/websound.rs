//! `websound`: loads and plays an `<audio>` or `<video>` of a page. Started by the Browser only; it
//! has no access to files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_media::Source;
use vayra_user::http::{self, Download, Extras, Url};
use vayra_user::media::{order, pair, report, UNKNOWN};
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

    let file = if data.is_empty() {
        let url = Url::parse(address).ok_or("this is not a valid address")?;
        match Remote::new(url, extras)? {
            Ok(file) => file,
            Err(Moved(address)) => {
                let words: Vec<u8> = address.bytes().take(4000).collect();
                return to.send(&[&[report::MOVED], &words[..]].concat()).map_err(gone);
            }
        }
    } else {
        Remote::of(data)
    };
    let mut film = Film::open(file, None)?;
    let length = film.length_ms().unwrap_or(UNKNOWN);
    let (w, h) = film.size().unwrap_or((0, 0));
    to.send(&[&[report::READY], &length.to_le_bytes()[..], &w.to_le_bytes(), &h.to_le_bytes()].concat()).map_err(gone)?;
    let (mut told, mut looked) = (0, time_ms());
    let mut ended = false;
    // The Browser has not looked at the last picture yet.
    let mut unseen = false;
    loop {
        if let Some(why) = film.lacks.take() {
            let words: Vec<u8> = why.bytes().take(500).collect();
            to.send(&[&[report::LACKS], &words[..]].concat()).map_err(gone)?;
        }
        let wait = match film.next_in() {
            Some(ms) if film.playing() && !unseen => ms.min(FILL_MS),
            _ if film.playing() => FILL_MS,
            _ => LOOK_MS,
        };
        let mut buf = [0; MAX_MESSAGE];
        let mut news = false;
        match receive_any(inbox, film.reports().unwrap_or(inbox), &mut buf, Wait::Ms(wait)) {
            Ok((r, true)) => film.says(&buf[..r.len], r.cap, r.sender),
            Ok((r, false)) => {
                if let Some(cap) = r.cap {
                    let _ = cap.close();
                }
                news = true;
                match buf[..r.len] {
                    [order::PLAY, on] => {
                        if on == 1 && core::mem::take(&mut ended) {
                            film.seek_ms(0)?;
                        }
                        film.play(on == 1)?;
                    }
                    [order::SEEK, ref ms @ ..] => {
                        ended = false;
                        film.seek_ms(ms.first_chunk().map_or(0, |b| u64::from_le_bytes(*b)))?;
                    }
                    [order::VOLUME, percent] => film.set_volume(percent)?,
                    [order::SEEN] => (unseen, news) = (false, false),
                    [order::SIZE, ref size @ ..] => {
                        news = false;
                        if let Some((w, h)) = pair(size) {
                            film.set_size(w, h);
                        }
                    }
                    _ => news = false,
                }
            }
            Err(SysError::TimedOut) => {}
            Err(_) => return Ok(()),
        }
        if !film.playing() && time_ms() >= looked + LOOK_MS {
            looked = time_ms();
            if to.try_send(&[0]) == Err(SysError::Closed) {
                return Ok(());
            }
        }
        let goes_on = film.tick()?;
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
            to.send(&[&[report::TIME], &film.position_ms().to_le_bytes()[..], &[film.playing() as u8]].concat()).map_err(gone)?;
        }
    }
}
