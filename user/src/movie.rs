//! Playing films: the sound with a [`Player`], the pictures with `decoder`, which decodes them
//! with large code from elsewhere and can do nothing else. What time it is, the sound says; a
//! film without any has its own clock.

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use vayra_media::stream::{Feed, Shared as Frames};
use vayra_media::{Codec, Movie, Packet, Sound, Source};

use crate::env::{pipe, Command};
use crate::scripts::send_bytes;
use crate::sound::Player;
use crate::{free_memory, kill, opus, time_ms, unmap, wait, Cap, SysError};

/// To `decoder`.
pub mod order {
    /// A [`super::Job`] and the packet.
    pub const PACKET: u8 = 1;
    /// Nothing, only to see whether it is still there.
    pub const LOOK: u8 = 2;
}

/// From `decoder`.
pub mod report {
    /// Generation (`u32`), time (`u64`), width and height (`u32`). Attached: the pixels.
    pub const PICTURE: u8 = 1;
    /// A packet is dealt with.
    pub const DONE: u8 = 2;
}

pub const PICTURE_LEN: usize = 21;

/// What to do with a packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Job {
    /// Comes back with the picture: those from before the user went elsewhere do not count.
    pub generation: u32,
    /// In milliseconds.
    pub time: u64,
    /// Only needed for the next ones.
    pub hidden: bool,
    /// How large it will be shown; it need not be much larger.
    pub size: (u32, u32),
}

const JOB_LEN: usize = 21;

impl Job {
    fn write(&self, packet: &[u8]) -> Vec<u8> {
        let mut all = Vec::with_capacity(JOB_LEN + packet.len());
        all.extend(self.generation.to_le_bytes());
        all.extend(self.time.to_le_bytes());
        all.push(self.hidden as u8);
        all.extend((self.size.0 as u32).to_le_bytes());
        all.extend((self.size.1 as u32).to_le_bytes());
        all.extend_from_slice(packet);
        all
    }

    pub fn read(content: &[u8]) -> Option<(Self, &[u8])> {
        let (head, packet) = content.split_first_chunk::<JOB_LEN>()?;
        let short = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let time = u64::from_le_bytes(head[4..12].try_into().ok()?);
        Some((Self { generation: short(0), time, hidden: head[12] != 0, size: (short(13), short(17)) }, packet))
    }
}

/// Packets that the decoder has at the same time, and pictures made in advance.
const MAX_AT_WORK: usize = 3;
const MAX_READY: usize = 8;
/// Of what is made in advance.
const MAX_BYTES: u64 = 64 << 20;
/// This far behind, it goes on with the next picture that needs none before it.
const FAR_BEHIND_MS: u64 = 1000;
/// Even if it is always too slow, something is seen so often.
const AT_LEAST_MS: u64 = 250;
/// After so long without news it looks whether the decoder is still there.
const QUIET_MS: u64 = 1000;
/// Until it is said how large the film is shown.
const USUAL_SIZE: (u32, u32) = (1280, 720);
/// Of one picture.
const MAX_PIXELS: usize = 4096 * 2304;

/// A picture, `0xFFRRGGBB` for each pixel, in shared memory.
pub struct Shown {
    time: u64,
    pub size: (u32, u32),
    pub pixels: Cap,
}

impl Shown {
    fn bytes(&self) -> u64 {
        self.size.0 as u64 * self.size.1 as u64 * 4
    }
}

impl Shown {
    /// Its pixels, if there is memory for them. Nothing about them is trusted.
    pub fn read(&self, to: &mut Vec<u32>) -> Option<()> {
        let count = usize::try_from(self.bytes() / 4).ok().filter(|c| (1..=MAX_PIXELS).contains(c))?;
        if to.len() < count && free_memory() < count as u64 * 8 {
            return None;
        }
        let (at, size) = self.pixels.map_raw(false).ok()?;
        if count * 4 <= size {
            to.resize(count, 0);
            unsafe { core::ptr::copy_nonoverlapping(at as *const u32, to.as_mut_ptr(), count) };
        }
        unsafe { unmap(at) }.ok()?;
        (count * 4 <= size).then_some(())
    }
}

/// Whether a file can probably be shown, by its name.
pub fn is_film(name: &str) -> bool {
    let end = name.rsplit('.').next().unwrap_or("");
    ["webm", "mkv", "mp4", "m4v", "mov"].iter().any(|e| end.eq_ignore_ascii_case(e))
}

impl Drop for Shown {
    fn drop(&mut self) {
        let _ = self.pixels.close();
    }
}

/// Reports of a decoder: where it sends them, and where they are received.
pub type Pipe = (Cap, Cap);

/// The program that decodes. It ends with this.
pub(crate) struct Decoder {
    pid: u64,
    pub(crate) reports: Cap,
    pub(crate) orders: Cap,
    /// The reports go elsewhere, too.
    is_shared: bool,
}

impl Decoder {
    /// `kind`: what it decodes; `detail`: what it has to know. `pipe`: use this one.
    pub(crate) fn start(kind: &str, detail: Option<String>, given: Option<Pipe>) -> Result<Self, SysError> {
        let (theirs, reports) = given.map_or_else(pipe, Ok)?;
        let (orders, inbox) = pipe()?;
        let args: Vec<String> = [kind.into()].into_iter().chain(detail).collect();
        let command = Command {
            console: Some(theirs),
            inbox: Some(inbox),
            files: None,
            network: None,
            sound: None,
            link: None,
            windows: None,
            ..Command::new("decoder", &args)
        };
        let pid = command.start();
        // From here on only the program has these, so its end is noticed.
        let _ = inbox.close();
        if given.is_none() {
            let _ = theirs.close();
        }
        let own = Self { pid: *pid.as_ref().unwrap_or(&0), reports, orders, is_shared: given.is_some() };
        pid.map(|_| own)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if self.pid != 0 {
            let _ = kill(self.pid);
            let _ = wait(self.pid);
        }
        let _ = self.orders.close();
        if !self.is_shared {
            let _ = self.reports.close();
        }
    }
}

/// Video codecs included in this build, in plain English.
pub fn supported_codecs() -> &'static str {
    match (vayra_video::Codec::H264.is_here(), vayra_video::Codec::H265.is_here()) {
        (true, true) => "AV1, VP8, VP9, H.264 and H.265",
        (true, false) => "AV1, VP8, VP9 and H.264",
        (false, true) => "AV1, VP8, VP9 and H.265",
        (false, false) => "AV1, VP8 and VP9",
    }
}

fn start_decoder(codec: Codec, pipe: Option<Pipe>) -> Result<Decoder, String> {
    let kind = match codec {
        Codec::Av1 => "av1",
        Codec::Vp8 => "vp8",
        Codec::Vp9 => "vp9",
        Codec::H264 if vayra_video::Codec::H264.is_here() => "h264",
        Codec::H265 if vayra_video::Codec::H265.is_here() => "h265",
        Codec::H264 => return Err("this system was built without H.264 support".into()),
        Codec::H265 => return Err("this system was built without H.265 support".into()),
    };
    Decoder::start(kind, None, pipe).map_err(|e| alloc::format!("cannot start the decoder: {e:?}"))
}

struct Pictures<S> {
    movie: Movie,
    source: S,
    /// What the decoder is for, and how large the pictures are now.
    kind: (Codec, (u32, u32)),
    pipe: Option<Pipe>,
    /// `None` once it has failed.
    decoder: Option<Decoder>,
    generation: u32,
    /// The next packet, read already to know when it is.
    ahead: Option<Packet>,
    at_end: bool,
    /// Times of the packets that the decoder has.
    at_work: VecDeque<u64>,
    /// When the decoder last said something.
    heard: u64,
    /// By time. Some are decoded after others that are shown later.
    ready: VecDeque<Shown>,
    /// Nothing was shown since it went to another place.
    is_new: bool,
    /// The time of the picture that was shown last.
    shown: u64,
    /// Where it began to decode, once that is known: what is shown before needs others that
    /// were left out.
    start: Option<u64>,
    /// The place of the last packet, and the latest time of all since the start.
    sent: Option<u64>,
    latest: u64,
    /// The latest times of a packet, of one that is to be seen, and of the last jump.
    last: u64,
    seen: u64,
    jumped: u64,
    size: (u32, u32),
}

impl<S: Source> Pictures<S> {
    fn open(mut source: S, pipe: Option<Pipe>) -> Result<Option<Self>, String> {
        let Some(movie) = Movie::open(&mut source).map_err(|why| {
            // `media` does not depend on `video`, so swap in only the codecs this build has.
            if why.contains("only AV1, VP8, VP9, H.264 and H.265") {
                alloc::format!("films of this kind cannot be shown, only {}", supported_codecs())
            } else {
                why
            }
        })? else { return Ok(None) };
        Self::of(movie, source, pipe).map(Some)
    }

    fn of(movie: Movie, source: S, pipe: Option<Pipe>) -> Result<Self, String> {
        let decoder = start_decoder(movie.codec, pipe)?;
        Ok(Self {
            kind: (movie.codec, movie.size),
            pipe,
            movie,
            source,
            decoder: Some(decoder),
            generation: 0,
            ahead: None,
            at_end: false,
            at_work: VecDeque::new(),
            heard: time_ms(),
            ready: VecDeque::new(),
            is_new: true,
            shown: 0,
            start: None,
            sent: None,
            latest: 0,
            last: 0,
            seen: 0,
            jumped: 0,
            size: USUAL_SIZE,
        })
    }

    /// Everything was shown, or nothing more will be.
    fn is_over(&self) -> bool {
        self.decoder.is_none() || self.at_end && self.ahead.is_none() && self.at_work.is_empty() && self.ready.is_empty()
    }

    /// It is not known yet what comes next.
    fn is_waiting(&self) -> bool {
        self.ready.is_empty() && !self.is_over()
    }

    fn seek(&mut self, ms: u64) -> Result<(), String> {
        self.movie.seek(&mut self.source, ms)?;
        self.generation = self.generation.wrapping_add(1);
        self.ready.clear();
        (self.ahead, self.at_end, self.is_new) = (None, false, true);
        (self.last, self.seen, self.jumped) = (ms, ms, ms);
        (self.start, self.sent, self.latest) = (None, None, 0);
        Ok(())
    }

    /// Nothing in a report is trusted.
    fn says(&mut self, message: &[u8], cap: Option<Cap>) {
        self.heard = time_ms();
        match message.first() {
            Some(&report::DONE) => {
                self.at_work.pop_front();
            }
            Some(&report::PICTURE) if message.len() == PICTURE_LEN => {
                let short = |at: usize| u32::from_le_bytes([message[at], message[at + 1], message[at + 2], message[at + 3]]);
                let time = short(5) as u64 | (short(9) as u64) << 32;
                let Some(pixels) = cap else { return };
                let picture = Shown { time, size: (short(13), short(17)), pixels };
                let is_late = !self.is_new && time < self.shown;
                if short(1) == self.generation && self.ready.len() < MAX_READY * 2 && !is_late {
                    let at = self.ready.partition_point(|p| p.time <= time);
                    self.ready.insert(at, picture);
                }
                return;
            }
            _ => {}
        }
        if let Some(cap) = cap {
            let _ = cap.close();
        }
    }

    /// Gives the decoder more to do. `now`: what is heard.
    fn pump(&mut self, now: u64) -> Result<(), String> {
        let Some(mut orders) = self.decoder.as_ref().map(|d| d.orders) else { return Ok(()) };
        if !self.at_work.is_empty() && time_ms() > self.heard + QUIET_MS {
            self.heard = time_ms();
            if orders.try_send(&[order::LOOK, 0]) == Err(SysError::Closed) {
                self.decoder = None;
                return Err("the decoder has stopped".into());
            }
        }
        if now > self.last + FAR_BEHIND_MS && now > self.jumped + FAR_BEHIND_MS && !self.at_end {
            self.jump(now)?;
        }
        while self.at_work.len() < MAX_AT_WORK && self.has_room() {
            let packet = match self.ahead.take() {
                Some(packet) => packet,
                None if self.at_end => break,
                None => match self.movie.next(&mut self.source)? {
                    Some(packet) => packet,
                    None => {
                        self.at_end = !self.movie.waits();
                        break;
                    }
                },
            };
            let kind = self.movie.kind_of(&packet);
            if kind.0 != self.kind.0 {
                // First, the pictures that the old one still makes.
                if !self.at_work.is_empty() {
                    self.ahead = Some(packet);
                    break;
                }
                self.decoder = None;
                let new = start_decoder(kind.0, self.pipe)?;
                orders = new.orders;
                self.decoder = Some(new);
            }
            self.kind = kind;
            self.ahead = self.movie.next(&mut self.source)?;
            self.at_end = self.ahead.is_none() && !self.movie.waits();
            // Nobody would see it, as a later one is shown already.
            let is_later = |time: u64| packet.time < time && time <= now;
            let late = is_later(self.latest) || self.ahead.as_ref().is_some_and(|a| is_later(a.time));
            let hidden = packet.time < *self.start.get_or_insert(packet.time) || late && (self.is_new || packet.time < self.seen + AT_LEAST_MS);
            if !hidden {
                self.seen = self.seen.max(packet.time);
            }
            self.latest = self.latest.max(packet.time);
            self.last = self.last.max(packet.time);
            self.sent = Some(packet.at);
            let job = Job { generation: self.generation, time: packet.time, hidden, size: self.size };
            let data = self.movie.load(&mut self.source, &packet)?;
            match send_bytes(orders, order::PACKET, &job.write(&data), false) {
                Ok(()) => self.at_work.push_back(packet.time),
                Err(SysError::Closed) => {
                    self.decoder = None;
                    return Err("the decoder has stopped".into());
                }
                // Damage that heals with the next complete picture.
                Err(_) => {}
            }
            if self.at_work.len() == 1 {
                self.heard = time_ms();
            }
        }
        Ok(())
    }

    /// Whether one more picture can be made in advance.
    fn has_room(&self) -> bool {
        let count = (self.ready.len() + self.at_work.len()) as u64;
        let each = self.ready.back().map_or(0, Shown::bytes);
        // The rest of the memory is for others.
        let most = MAX_BYTES.min((free_memory() + self.ready.len() as u64 * each) / 4);
        // The next one is needed before those that are there: it has to be made even so.
        let (least, most) = if self.waits_for_earlier() { (4, most * 2) } else { (2, most) };
        count < least || count < MAX_READY as u64 && (count + 1) * each <= most
    }

    /// A picture that is shown before the first one here is still to come.
    fn waits_for_earlier(&self) -> bool {
        let next = self.ahead.iter().map(|a| a.time).chain(self.at_work.iter().copied()).min();
        next.is_some_and(|next| self.ready.front().is_some_and(|p| next < p.time))
    }

    /// Goes on with a later packet if one can start there.
    fn jump(&mut self, now: u64) -> Result<(), String> {
        self.jumped = now;
        let last = self.last;
        self.movie.seek(&mut self.source, now)?;
        let mut is_next = self.sent.is_none();
        loop {
            self.ahead = self.movie.next(&mut self.source)?;
            let Some(next) = &self.ahead else {
                self.at_end = !self.movie.waits();
                return Ok(());
            };
            if self.sent.is_none() || next.is_key && next.time > last {
                (self.start, self.latest) = (None, 0);
                return Ok(());
            }
            // It stays where it was, or where it can be only a little later.
            if is_next || next.time > last + FAR_BEHIND_MS {
                return Ok(());
            }
            is_next = self.sent == Some(next.at);
        }
    }

    /// The picture for this time if it is not seen yet; what is older is left out.
    fn due(&mut self, now: u64) -> Option<Shown> {
        while self.ready.get(1).is_some_and(|p| p.time <= now) {
            self.ready.pop_front();
        }
        let next = self.ready.front()?.time;
        if next <= now || self.is_new && !(self.waits_for_earlier() && self.has_room()) {
            let picture = self.ready.pop_front()?;
            (self.is_new, self.shown) = (false, next);
            return Some(picture);
        }
        None
    }
}

/// So that sound and pictures read the same file.
struct Shared<S>(Rc<RefCell<S>>);

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<S: Source> Source for Shared<S> {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        self.0.borrow_mut().read(at)
    }
}

/// A film, or only sound. [`Self::tick`] must be called several times a second while it plays.
pub struct Film<S> {
    sound: Option<Player<Shared<S>>>,
    /// The sound can be shorter than the pictures.
    sound_over: bool,
    pictures: Option<Pictures<Shared<S>>>,
    /// Without sound: where it is, and when that was.
    clock: (u64, u64),
    playing: bool,
    stream: Option<Stream>,
    /// Why there are no pictures, or no sound.
    pub lacks: Option<String>,
}

/// What a film has that arrives in pieces while it plays.
struct Stream {
    parts: Vec<Frames>,
    length: Option<u64>,
    /// It wants to go on, but something is missing.
    stalled: bool,
}

/// So much must be there to go on, in microseconds, and to go on for a while.
const LEAST_AHEAD: u64 = 150_000;
const ENOUGH_AHEAD: u64 = 1_000_000;

/// How much of a film in pieces is there, in the numbers that pages use (`readyState`).
pub mod ready {
    pub const NOTHING: u8 = 1;
    pub const NOW: u8 = 2;
    pub const SOON: u8 = 3;
    pub const ENOUGH: u8 = 4;
}

impl<S: Source> Film<S> {
    /// `pipe`: where decoders report, for programs that listen to it all the time.
    pub fn open(source: S, pipe: Option<Pipe>) -> Result<Self, String> {
        let source = Shared(Rc::new(RefCell::new(source)));
        let pictures = Pictures::open(source.clone(), pipe);
        let sound = Sound::open_with(source, &opus::start).and_then(Player::of);
        let (sound, pictures, lacks) = match (sound, pictures) {
            (Ok(sound), Ok(pictures)) => (Some(sound), pictures, None),
            (Ok(sound), Err(why)) => (Some(sound), None, Some(why)),
            (Err(why), Ok(Some(pictures))) => (None, Some(pictures), Some(why)),
            (Err(why), Ok(None)) | (Err(_), Err(why)) => return Err(why),
        };
        Ok(Self { sound, sound_over: false, pictures, clock: (0, 0), playing: false, stream: None, lacks })
    }

    /// Plays what is put into these, all of which must know what they contain.
    pub fn of_stream(feeds: &[&Feed], source: S, length: Option<u64>) -> Result<Self, String> {
        let source = Shared(Rc::new(RefCell::new(source)));
        let mut parts = Vec::new();
        let mut pictures = None;
        if let Some((about, frames)) = feeds.iter().find_map(|f| f.pictures()) {
            parts.push(frames.clone());
            pictures = Movie::of_stream(&about, frames).map(|m| Pictures::of(m, source, None)).transpose()?;
        }
        let mut sound = None;
        if let Some(frames) = feeds.iter().find_map(|f| f.sound()) {
            parts.push(frames.clone());
            sound = Some(Player::of(Sound::of_stream(frames, &opus::start)));
        }
        let (sound, lacks) = match sound {
            Some(Err(why)) if pictures.is_some() => {
                // Its time is not waited for then.
                parts.truncate(1);
                (None, Some(why))
            }
            other => (other.transpose()?, None),
        };
        Ok(Self { sound, sound_over: false, pictures, clock: (0, 0), playing: false, stream: Some(Stream { parts, length, stalled: false }), lacks })
    }

    pub fn set_length(&mut self, ms: Option<u64>) {
        if let Some(stream) = &mut self.stream {
            stream.length = ms;
        }
    }

    /// See [`ready`].
    pub fn ready(&self) -> u8 {
        let Some(stream) = &self.stream else { return ready::ENOUGH };
        let at = self.position_ms().saturating_mul(1000);
        // At the very end, nothing is missing.
        let parts = stream.parts.iter().map(|p| p.borrow());
        let ahead = parts.map(|p| if p.is_after_all(at) { Some(ENOUGH_AHEAD) } else { p.ahead(at, ENOUGH_AHEAD) }).min().flatten();
        match ahead {
            None => ready::NOTHING,
            Some(a) if a < LEAST_AHEAD => ready::NOW,
            Some(a) if a < ENOUGH_AHEAD => ready::SOON,
            _ => ready::ENOUGH,
        }
    }

    pub fn stalled(&self) -> bool {
        self.stream.as_ref().is_some_and(|s| s.stalled)
    }

    /// Stops and goes on by what is there.
    fn look_ahead(&mut self) -> Result<(), String> {
        let stalled = self.playing && self.ready() < ready::SOON;
        let Some(stream) = &mut self.stream else { return Ok(()) };
        if core::mem::replace(&mut stream.stalled, stalled) != stalled {
            self.clock.1 = time_ms();
            if let Some(sound) = self.sound.as_mut().filter(|_| !self.sound_over) {
                sound.play(self.playing && !stalled)?;
            }
        }
        Ok(())
    }

    /// Of its pictures, if it has any.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.pictures.as_ref().map(|p| p.kind.1)
    }

    pub fn length_ms(&self) -> Option<u64> {
        if let Some(stream) = &self.stream {
            return stream.length;
        }
        self.sound.as_ref().and_then(Player::length_ms).max(self.pictures.as_ref().and_then(|p| p.movie.length))
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn position_ms(&self) -> u64 {
        match &self.sound {
            Some(sound) if !self.sound_over => sound.position_ms(),
            _ => self.clock.0,
        }
    }

    /// How large its pictures are shown.
    pub fn set_size(&mut self, w: u32, h: u32) {
        if let Some(p) = &mut self.pictures {
            p.size = (w.clamp(1, 8192), h.clamp(1, 8192));
        }
    }

    pub fn set_volume(&mut self, percent: u8) -> Result<(), String> {
        self.sound.as_mut().map_or(Ok(()), |s| s.set_volume(percent))
    }

    pub fn play(&mut self, on: bool) -> Result<(), String> {
        self.playing = on;
        self.clock.1 = time_ms();
        if let Some(stream) = &mut self.stream {
            stream.stalled = false;
        }
        match &mut self.sound {
            Some(sound) if !self.sound_over => sound.play(on)?,
            _ => {}
        }
        self.look_ahead()
    }

    pub fn seek_ms(&mut self, ms: u64) -> Result<(), String> {
        let ms = self.length_ms().map_or(ms, |l| ms.min(l));
        self.clock = (ms, time_ms());
        if let Some(sound) = &mut self.sound {
            sound.seek_ms(ms)?;
            let was_over = core::mem::take(&mut self.sound_over);
            if was_over && self.playing && !self.stream.as_ref().is_some_and(|s| s.stalled) {
                sound.play(true)?;
            }
        }
        match &mut self.pictures {
            Some(pictures) => pictures.seek(ms),
            None => Ok(()),
        }
    }

    /// Reads on. `false` once everything was heard and seen.
    pub fn tick(&mut self) -> Result<bool, String> {
        self.look_ahead()?;
        let stalled = self.stalled();
        let now = time_ms();
        let since = now.saturating_sub(core::mem::replace(&mut self.clock.1, now));
        let is_waiting = self.pictures.as_ref().is_some_and(Pictures::is_waiting);
        match &mut self.sound {
            Some(sound) if !self.sound_over => {
                if self.playing && !sound.fill()? {
                    self.clock.0 = sound.position_ms();
                    self.sound_over = true;
                    sound.play(false)?;
                }
            }
            // It waits for pictures that are not there yet.
            _ if self.playing && !stalled && !is_waiting => self.clock.0 += since,
            _ => {}
        }
        let at = self.position_ms();
        if let Some(pictures) = &mut self.pictures {
            if let Err(why) = pictures.pump(at) {
                // The sound can go on.
                if self.sound.is_none() {
                    return Err(why);
                }
                self.lacks = Some(why);
                self.pictures = None;
            }
        }
        let is_heard = self.sound.is_none() || self.sound_over;
        let is_seen = self.pictures.as_ref().is_none_or(|p| p.is_over() && (self.sound.is_some() || at >= p.movie.length.unwrap_or(0).max(p.last)));
        Ok(!(is_heard && is_seen))
    }

    /// The picture to show from now on. Those that nobody asked for in time are left out.
    pub fn picture(&mut self) -> Option<Shown> {
        let at = self.position_ms();
        self.pictures.as_mut()?.due(at)
    }

    /// In how many milliseconds the next picture is to be shown.
    pub fn next_in(&self) -> Option<u64> {
        let next = self.pictures.as_ref()?.ready.front()?;
        Some(next.time.saturating_sub(self.position_ms()))
    }

    /// Where the decoder reports, to be waited for together with what else can happen.
    pub fn reports(&self) -> Option<Cap> {
        Some(self.pictures.as_ref()?.decoder.as_ref()?.reports)
    }

    /// Something came from there. Others may have sent it, such as the decoder before.
    pub fn says(&mut self, message: &[u8], cap: Option<Cap>, sender: u64) {
        let pictures = self.pictures.as_mut().filter(|p| p.decoder.as_ref().is_some_and(|d| d.pid == sender));
        match (pictures, cap) {
            (Some(p), cap) => p.says(message, cap),
            (None, Some(cap)) => drop(cap.close()),
            _ => {}
        }
    }
}
