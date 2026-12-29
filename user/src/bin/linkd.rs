//! Keeps the link to the user's other device: pairs with it, finds it in the network, and
//! carries files, the clipboard and what apps were doing. `vayra_link` has the protocol.
//!
//! It is the only program that others in the network can reach, so it may use just two
//! folders: the one with its key and the documents.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_link::folder::{Part, Unpacker};
use vayra_link::message::{safe_name, Kind, Message, Sum, CHUNK, MAX_IN_MEMORY, MAX_LABEL as LONGEST_LABEL};
use vayra_link::{
    new_code, Beacon, Frames, Identity, LinkError, Opening, Paired, Pairing, Partner, Session, CODE_DIGITS, PORT,
};
use vayra_user::files::{FileError, FsError};
use vayra_user::link::{event, request, role, State, LOST, RECEIVED};
use vayra_user::net::{event as net_event, request as net_request};
use vayra_user::trees::{self, free_folder, free_name, say, Outcome};
use vayra_user::*;

entry!(main);

const IDENTITY: &str = "/System/private/identity";
const PARTNER: &str = "/System/private/partner";
/// Exists if the clipboard is not to be shared.
const OWN_CLIPBOARD: &str = "/System/private/own-clipboard";
/// Name of a file until it is complete. There is one at a time.
const PARTIAL: &str = ".part~";
const ENDED: &str = "the pairing has ended";
const PARTIAL_FOLDER: &str = ".folder~";
/// After an interruption, the part that came is kept for so long.
const KEEP_MS: u64 = 600_000;

/// Strangers get this long to show that they are the partner.
const HANDSHAKE_MS: u64 = 5000;
const CONNECT_MS: u64 = 10_000;
/// A code that nobody enters is not valid for ever.
const SHOW_MS: u64 = 300_000;
/// Wrong codes until the user has to start again.
const MAX_WRONG: u32 = 5;
const MAX_CALLERS: usize = 3;
const PAIRING_BEACON_MS: u64 = 1500;
/// While the partner is not there: often at first, then less and less.
const BEACON_MS: (u64, u64) = (1000, 30_000);
const FOUND_MS: u64 = 6000;
const LOCKED_MS: u64 = 2000;
const RETRY_MS: u64 = 10;
const LOOK_MS: u64 = 2000;
/// Frames waiting for the network, before more is read.
const FULL: usize = 4;
/// Label of the events about datagrams; connections follow.
const DATAGRAMS: u32 = 1;

fn source(out: &mut [u8]) -> Result<(), ()> {
    random(out).map_err(|_| ())
}

enum Stage {
    Listening,
    /// To a device that shows this code, or to the partner.
    Connecting(Option<String>),
    /// Somebody called; what they are after is not known yet.
    Called,
    Pairing(Pairing),
    Opening(Opening),
    /// `Some`: becomes the partner once the session has proven to be real.
    Session(Session, Option<Partner>),
    /// The session with the partner.
    Linked(Session),
    /// Sends what is left, then ends.
    Leaving,
}

struct Connection {
    label: u32,
    /// At the network server, once known.
    id: Option<u32>,
    stage: Stage,
    frames: Frames,
    outbox: VecDeque<Vec<u8>>,
    /// The network server has not taken the last frame yet.
    sending: bool,
    until: Option<u64>,
}

impl Connection {
    fn say(&mut self, m: &Message) {
        if let Stage::Session(s, _) | Stage::Linked(s) = &mut self.stage {
            // Cannot fail: messages have a limited size.
            self.outbox.extend(s.seal(&m.encode()));
        }
    }
}

struct Showing {
    code: String,
    wrong: u32,
    until: u64,
}

/// A file or folder being sent by another program.
struct Sending {
    owner: u64,
    kind: Kind,
    number: u32,
    left: u64,
    /// Where to answer once there is room, or at the end.
    answer: Option<Cap>,
    /// The other device has not said yet how much it already has.
    starting: bool,
    ending: bool,
    /// The other device has it.
    done: bool,
    failed: Option<String>,
}

/// A text or an app's state being sent.
struct Sharing {
    kind: Kind,
    number: u32,
    label: String,
    content: Vec<u8>,
    /// How much was sent; `None` before the start.
    at: Option<usize>,
}

/// Something arriving.
struct Arriving {
    kind: Kind,
    number: u32,
    label: String,
    size: u64,
    got: u64,
    /// Of a file or folder, its place; else the content.
    path: String,
    content: Vec<u8>,
    sum: Sum,
    unpacker: Unpacker,
    /// The file in the folder that is written, and how much of it is there.
    file: (String, u64),
}

impl Arriving {
    /// Writes the next part of a folder.
    fn unpack(&mut self, data: &[u8]) -> Outcome {
        let Self { path, unpacker, file, .. } = self;
        let show = |e: FileError| format!("{e}");
        unpacker.push(data, |part| match part {
            Part::Folder(name) => files::make_folder(&files::join(path, name)).map_err(show),
            Part::File(name) => {
                *file = (files::join(path, name), 0);
                files::create(&file.0).map_err(show)
            }
            Part::Data(data) => {
                files::write(&file.0, file.1, data).map_err(show)?;
                file.1 += data.len() as u64;
                Ok(())
            }
        })
    }

    fn remove(self) {
        if !self.path.is_empty() {
            let _ = trees::remove(&self.path);
        }
    }
}

struct Server {
    requests: Cap,
    net: Cap,
    network: Option<Cap>,
    subscriber: Option<Cap>,
    /// Events the subscriber has no room for yet.
    events: VecDeque<(Vec<u8>, Option<Cap>)>,
    name: String,
    me: Option<Identity>,
    trouble: String,
    load_at: u64,
    partner: Option<Partner>,
    /// Another number for each partner, so that nothing goes on to the wrong one.
    pairing: u32,
    clipboard: bool,
    connections: Vec<Connection>,
    last_label: u32,
    linked_at: u64,
    showing: Option<Showing>,
    message: String,
    found: Vec<([u8; 4], String, u64)>,
    beacon_at: u64,
    beacon_ms: u64,
    answered_at: u64,
    last_number: u32,
    sending: Option<Sending>,
    look_at: u64,
    sharing: Vec<Sharing>,
    arriving: Vec<Arriving>,
    /// Was arriving when the connection was lost, and until when it can go on.
    kept: Option<(Arriving, u64)>,
}

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("linkd: {e:?}");
            1
        }
    }
}

fn run() -> Result<u32, SysError> {
    let ready = env::ready().ok_or(SysError::Denied)?;
    let (net, requests) = (endpoint()?, env::inbox().ok_or(SysError::Denied)?);
    ready.send(&[])?;
    let mut s = Server {
        requests,
        net,
        network: env::network(),
        subscriber: None,
        events: VecDeque::new(),
        name: "VayraOS".into(),
        me: None,
        trouble: String::new(),
        load_at: 0,
        partner: None,
        pairing: {
            let mut random = [0; 4];
            let _ = source(&mut random);
            u32::from_le_bytes(random)
        },
        clipboard: true,
        connections: Vec::new(),
        last_label: DATAGRAMS,
        linked_at: 0,
        showing: None,
        message: String::new(),
        found: Vec::new(),
        beacon_at: 0,
        beacon_ms: BEACON_MS.0,
        answered_at: 0,
        last_number: 0,
        sending: None,
        look_at: 0,
        sharing: Vec::new(),
        arriving: Vec::new(),
        kept: None,
    };
    let mut buf = [0; MAX_MESSAGE];
    loop {
        s.work();
        let mut wait = s.next_wait();
        for _ in 0..16 {
            match receive_any(net, requests, &mut buf, wait) {
                Ok((r, false)) => {
                    s.net_event(r.label, &buf[..r.len]);
                    if let Some(cap) = r.cap {
                        let _ = cap.close();
                    }
                }
                Ok((r, true)) => s.request(&buf[..r.len], &r),
                Err(SysError::TimedOut) => break,
                Err(e) => return Err(e),
            }
            // Makes room for more as soon as possible.
            s.flush();
            wait = Wait::Never;
        }
    }
}

impl Server {
    // --- What happens by itself ---

    fn next_wait(&self) -> Wait {
        let now = time_ms();
        let mut at = u64::MAX;
        self.connections.iter().filter_map(|c| c.until).for_each(|t| at = at.min(t));
        if self.me.is_none() {
            at = at.min(self.load_at);
        } else if self.wants_beacons() {
            at = at.min(self.beacon_at);
        }
        if let Some(s) = &self.showing {
            at = at.min(s.until);
        }
        if self.sending.is_some() {
            at = at.min(self.look_at);
        }
        if let Some((_, until)) = self.kept {
            at = at.min(until);
        }
        if !self.events.is_empty() {
            at = at.min(now + RETRY_MS);
        }
        match at {
            u64::MAX => Wait::Forever,
            at => Wait::Ms(at.saturating_sub(now)),
        }
    }

    fn work(&mut self) {
        let now = time_ms();
        if self.me.is_none() && now >= self.load_at {
            self.load();
        }
        while let Some(i) = self.connections.iter().position(|c| c.until.is_some_and(|t| t <= now)) {
            self.drop_connection(i);
        }
        if self.showing.as_ref().is_some_and(|s| s.until <= now) {
            self.showing = None;
        }
        if self.kept.as_ref().is_some_and(|k| k.1 <= now) {
            self.drop_kept();
        }
        self.listen_if_wanted();
        if self.me.is_some() && self.wants_beacons() && now >= self.beacon_at {
            self.send_beacon([255; 4]);
            let ms = if self.showing.is_some() { PAIRING_BEACON_MS } else { self.beacon_ms };
            self.beacon_ms = (self.beacon_ms * 2).min(BEACON_MS.1);
            self.beacon_at = now + ms;
        }
        if self.sending.is_some() && now >= self.look_at {
            self.look_at = now + LOOK_MS;
            self.look_after_sender();
        }
        self.pump();
        self.flush();
        self.send_events();
    }

    /// Reads the key and the partner, or makes a key at the first start.
    fn load(&mut self) {
        match self.try_load() {
            Ok(()) => {
                self.trouble.clear();
                self.clean_up();
                self.hurry();
                self.take_datagrams();
                self.tell_connected();
            }
            Err(e) => {
                self.trouble = e;
                let locked = files::disk_state().is_ok_and(|s| s.locked);
                self.load_at = match env::files().is_some() && self.network.is_some() {
                    // Without them it will never work.
                    false => u64::MAX,
                    true => time_ms() + if locked { LOCKED_MS } else { 15 * LOCKED_MS },
                };
            }
        }
    }

    fn try_load(&mut self) -> Outcome {
        self.network.ok_or("there is no network")?;
        let folder = &IDENTITY[..IDENTITY.rfind('/').unwrap_or(0)];
        match files::make_folder(folder) {
            Err(FileError::Fs(FsError::Exists)) => {}
            result => result.map_err(|e| format!("{e}"))?,
        }
        let missing = |e: &FileError| *e == FileError::Fs(FsError::NotFound);
        let me = match files::read_all(IDENTITY) {
            Ok(key) => Identity::load(&key, source).ok_or("the key of this device is damaged")?,
            Err(e) if missing(&e) => {
                let me = Identity::new(source).map_err(|_| "no random numbers")?;
                // A partner belongs to a key.
                let _ = files::remove(PARTNER);
                trees::save(IDENTITY, me.secret())?;
                me
            }
            Err(e) => return Err(format!("{e}")),
        };
        self.partner = match files::read_all(PARTNER) {
            Ok(p) => Some(Partner::decode(&p).ok_or("the data about the partner is damaged")?),
            Err(e) if missing(&e) => None,
            Err(e) => return Err(format!("{e}")),
        };
        self.clipboard = match files::stat(OWN_CLIPBOARD) {
            Ok(_) => false,
            Err(e) if missing(&e) => true,
            Err(e) => return Err(format!("{e}")),
        };
        self.me = Some(me);
        Ok(())
    }

    /// A file that was arriving when the computer was switched off.
    fn clean_up(&self) {
        for name in [PARTIAL, PARTIAL_FOLDER] {
            let _ = trees::remove(&files::join(RECEIVED, name));
        }
    }

    fn hurry(&mut self) {
        self.beacon_ms = BEACON_MS.0;
        self.beacon_at = 0;
    }

    fn wants_beacons(&self) -> bool {
        self.showing.is_some() || self.partner.is_some() && self.linked().is_none()
    }

    fn linked(&self) -> Option<usize> {
        self.connections.iter().position(|c| matches!(c.stage, Stage::Linked(_)))
    }

    // --- Network ---

    fn tell_network(&self, m: &[u8], label: Option<u32>) -> Result<(), SysError> {
        let network = self.network.ok_or(SysError::Closed)?;
        let Some(label) = label else { return network.send(m) };
        let events = self.net.label(label)?;
        let sent = network.send_with(m, events);
        events.close()?;
        sent
    }

    fn take_datagrams(&self) {
        let m = [&[net_request::DATAGRAMS], &PORT.to_le_bytes()[..]].concat();
        let _ = self.tell_network(&m, Some(DATAGRAMS));
    }

    fn send_beacon(&self, to: [u8; 4]) {
        let beacon = match (&self.showing, &self.partner, &self.me) {
            (Some(_), ..) => Beacon::Pairing(self.name.clone()),
            (None, Some(p), Some(me)) => match Beacon::here(me, p) {
                Ok(b) => b,
                Err(_) => return,
            },
            _ => return,
        };
        let port = PORT.to_le_bytes();
        let m = [&[net_request::SEND_DATAGRAM], &to[..], &port, &beacon.encode()].concat();
        let _ = self.tell_network(&m, None);
    }

    fn add(&mut self, stage: Stage, until: Option<u64>, m: &[u8]) {
        self.last_label = match self.last_label {
            l if l as u64 >= MAX_LABEL => DATAGRAMS + 1,
            l => l + 1,
        };
        if self.tell_network(m, Some(self.last_label)).is_ok() {
            self.connections.push(Connection {
                label: self.last_label,
                id: None,
                stage,
                frames: Frames::default(),
                outbox: VecDeque::new(),
                sending: false,
                until,
            });
        }
    }

    /// Nobody can connect unless there is somebody to wait for.
    fn listen_if_wanted(&mut self) {
        let wanted = self.me.is_some() && (self.partner.is_some() || self.showing.is_some());
        let listening = self.connections.iter().position(|c| matches!(c.stage, Stage::Listening));
        match listening {
            None if wanted => {
                let m = [&[net_request::LISTEN], &PORT.to_le_bytes()[..]].concat();
                self.add(Stage::Listening, None, &m);
            }
            Some(i) if !wanted && self.connections[i].id.is_some() => self.drop_connection(i),
            _ => {}
        }
    }

    fn connect(&mut self, to: [u8; 4], code: Option<String>) {
        let [a, b, c, d] = to;
        let host = format!("{a}.{b}.{c}.{d}");
        let m = [&[net_request::CONNECT], &PORT.to_le_bytes()[..], host.as_bytes()].concat();
        self.add(Stage::Connecting(code), Some(time_ms() + CONNECT_MS), &m);
    }

    fn net_event(&mut self, label: u32, m: &[u8]) {
        if label == DATAGRAMS {
            if let [net_event::DATAGRAM, a, b, c, d, data @ ..] = m {
                self.beacon([*a, *b, *c, *d], data);
            }
            return;
        }
        let Some(i) = self.connections.iter().position(|c| c.label == label) else {
            // It took too long. Do not leave it open.
            if let Some((&net_event::OPENED, id)) = m.split_first() {
                let _ = self.tell_network(&[&[net_request::CLOSE], &id[..id.len().min(4)]].concat(), None);
            }
            return;
        };
        let c = &mut self.connections[i];
        match m.split_first() {
            None => c.sending = false,
            Some((&(net_event::LISTENING | net_event::OPENED), rest)) => {
                c.id = rest.first_chunk().map(|id| u32::from_le_bytes(*id));
                if m[0] == net_event::OPENED {
                    self.opened(i);
                }
            }
            Some((&net_event::DATA, data)) => {
                c.frames.push(data);
                self.read_frames(label);
            }
            _ => self.drop_connection(i),
        }
    }

    fn read_frames(&mut self, label: u32) {
        // Handling a frame may end this connection, or another one.
        while let Some(i) = self.connections.iter().position(|c| c.label == label) {
            let handled = match self.connections[i].frames.next() {
                Ok(None) => return,
                Ok(Some(f)) => self.frame(i, &f),
                Err(e) => Err(e),
            };
            if handled.is_err() {
                self.failed(label);
                return;
            }
        }
    }

    fn opened(&mut self, i: usize) {
        let Some(me) = self.me.clone() else { return self.drop_connection(i) };
        let c = &mut self.connections[i];
        c.until = Some(time_ms() + HANDSHAKE_MS);
        let started = match core::mem::replace(&mut c.stage, Stage::Leaving) {
            Stage::Listening => {
                self.connections[i].stage = Stage::Called;
                let mut pairing = false;
                let mut callers = 0;
                for c in &self.connections {
                    pairing |= matches!(c.stage, Stage::Pairing(_));
                    callers += matches!(c.stage, Stage::Called | Stage::Pairing(_) | Stage::Session(..)) as usize;
                }
                match &self.showing {
                    // One at a time: a code is good for one guess.
                    Some(_) if pairing => Err(LinkError::Refused),
                    Some(s) => Pairing::start(&me, &self.name, &s.code, false)
                        .map(|(p, first)| (Stage::Pairing(p), first)),
                    None if callers > MAX_CALLERS => Err(LinkError::Refused),
                    None => return,
                }
            }
            Stage::Connecting(Some(code)) => Pairing::start(&me, &self.name, &code, true)
                .map(|(p, first)| (Stage::Pairing(p), first)),
            Stage::Connecting(None) => match &self.partner {
                Some(p) => Opening::connect(&me, p).map(|(o, first)| (Stage::Opening(o), first)),
                None => Err(LinkError::Invalid),
            },
            _ => Err(LinkError::Invalid),
        };
        match started {
            Ok((stage, first)) => {
                self.connections[i].stage = stage;
                self.connections[i].outbox.push_back(first);
            }
            Err(_) => self.drop_connection(i),
        }
    }

    fn frame(&mut self, i: usize, frame: &[u8]) -> Result<(), LinkError> {
        let c = &mut self.connections[i];
        match core::mem::replace(&mut c.stage, Stage::Leaving) {
            Stage::Called => {
                let (Some(me), Some(partner)) = (&self.me, &self.partner) else {
                    return Err(LinkError::Refused);
                };
                let (session, answer) = Opening::accept(me, partner, frame)?;
                c.stage = Stage::Session(session, None);
                c.outbox.push_back(answer);
            }
            Stage::Opening(opening) => {
                if self.partner.is_none() {
                    return Err(LinkError::Refused);
                }
                c.stage = Stage::Linked(opening.finish(frame)?);
                self.become_linked(i);
                self.connections.last_mut().expect("just linked").say(&Message::Hello);
            }
            Stage::Pairing(mut pairing) => {
                let shows = pairing.shows();
                let result = pairing.receive(frame);
                // Put back, so that a failure is known to be one of pairing.
                c.stage = Stage::Pairing(pairing);
                match result? {
                    Paired::Send(m) if m.is_empty() => {}
                    Paired::Send(m) => c.outbox.push_back(m),
                    Paired::Done(_, partner, session) if shows => {
                        // The other device knew the code.
                        c.stage = Stage::Linked(session);
                        self.accept_partner(partner);
                        self.become_linked(i);
                        self.connections.last_mut().expect("just linked").say(&Message::Hello);
                    }
                    Paired::Done(m, partner, session) => {
                        c.outbox.push_back(m);
                        c.stage = Stage::Session(session, Some(partner));
                    }
                }
            }
            Stage::Session(mut session, partner) => {
                let content = session.open(frame)?;
                if partner.is_none() && self.partner.is_none() {
                    return Err(LinkError::Refused); // Forgotten in the meantime.
                }
                c.stage = Stage::Linked(session);
                if let Some(p) = partner {
                    self.accept_partner(p);
                }
                self.become_linked(i);
                let label = self.connections.last().expect("just linked").label;
                self.receive(label, &content)?;
            }
            Stage::Linked(mut session) => {
                let content = session.open(frame);
                c.stage = Stage::Linked(session);
                let label = c.label;
                self.receive(label, &content?)?;
            }
            Stage::Leaving => {}
            Stage::Listening | Stage::Connecting(_) => return Err(LinkError::Invalid),
        }
        Ok(())
    }

    /// Now this connection is the link. An old one is of no use any more. Moves the
    /// connection to the end of the list.
    fn become_linked(&mut self, i: usize) {
        let mut new = self.connections.remove(i);
        new.until = None;
        while let Some(old) = self.linked() {
            self.drop_connection(old);
        }
        self.connections.push(new);
        self.linked_at = time_ms();
        self.hurry();
        self.tell_connected();
    }

    fn accept_partner(&mut self, partner: Partner) {
        self.showing = None;
        self.message = match trees::save(PARTNER, &partner.encode()) {
            Ok(()) => format!("Paired with {}", partner.name),
            Err(e) => format!("Paired until the next start: {e}"),
        };
        self.partner = Some(partner);
        self.pairing = self.pairing.wrapping_add(1);
    }

    /// Something not allowed arrived, or a wrong code.
    fn failed(&mut self, label: u32) {
        let Some(i) = self.connections.iter().position(|c| c.label == label) else { return };
        if let (Stage::Pairing(p), Some(s)) = (&self.connections[i].stage, &mut self.showing) {
            if p.shows() {
                s.wrong += 1;
                self.message = "Somebody entered a wrong code".into();
                match new_code(source) {
                    Ok(code) if s.wrong < MAX_WRONG => s.code = code,
                    _ => {
                        self.showing = None;
                        self.message = "Too many wrong codes".into();
                    }
                }
            }
        }
        self.drop_connection(i);
    }

    fn drop_connection(&mut self, i: usize) {
        let c = self.connections.remove(i);
        if let Some(id) = c.id {
            let m = [&[net_request::CLOSE], &id.to_le_bytes()[..]].concat();
            let _ = self.tell_network(&m, None);
        }
        match c.stage {
            Stage::Connecting(Some(_)) => self.message = "The other device does not answer".into(),
            Stage::Pairing(p) if !p.shows() => {
                self.message = "Wrong code. The other device shows a new one now.".into();
            }
            Stage::Session(_, Some(_)) => self.message = "Pairing was interrupted, try again".into(),
            Stage::Linked(_) => {
                self.sharing.clear();
                while !self.arriving.is_empty() {
                    if self.arriving[0].kind.is_large() && self.partner.is_some() {
                        self.drop_kept();
                        self.kept = Some((self.arriving.remove(0), time_ms() + KEEP_MS));
                    } else {
                        self.give_up_arriving(0);
                    }
                }
                self.sending_failed(if self.partner.is_some() { LOST } else { ENDED });
                self.hurry();
                self.tell_connected();
            }
            _ => {}
        }
    }

    /// Hands waiting frames to the network server, one for each connection.
    fn flush(&mut self) {
        let mut i = 0;
        while i < self.connections.len() {
            let c = &mut self.connections[i];
            if let (false, Some(id)) = (c.sending, c.id) {
                if let Some(frame) = c.outbox.pop_front() {
                    c.sending = true;
                    let label = c.label;
                    let m = [&[net_request::SEND], &id.to_le_bytes()[..], &frame].concat();
                    let _ = self.tell_network(&m, Some(label));
                } else if matches!(c.stage, Stage::Leaving) {
                    self.drop_connection(i);
                    continue;
                }
            }
            i += 1;
        }
    }

    fn beacon(&mut self, from: [u8; 4], data: &[u8]) {
        let now = time_ms();
        match (Beacon::decode(data), &self.partner, &self.me) {
            (Some(Beacon::Pairing(name)), None, _) if self.showing.is_none() => {
                self.found.retain(|f| f.0 != from && f.2 > now);
                if self.found.len() < 8 {
                    self.found.push((from, name, now + FOUND_MS));
                }
            }
            (Some(b), Some(p), Some(me)) if b.is_from(p) => {
                // Somebody who has a connection does not call. So the partner has lost
                // it, unless this was sent just before.
                if self.linked().is_some() && now < self.linked_at + 3000 {
                    return;
                }
                // One of the two connects, always the same one.
                if me.public() > p.public {
                    if now >= self.answered_at + 500 {
                        self.answered_at = now;
                        self.send_beacon(from);
                    }
                } else if !self.connections.iter().any(|c| matches!(c.stage, Stage::Connecting(_) | Stage::Opening(_))) {
                    self.connect(from, None);
                }
            }
            _ => {}
        }
    }

    // --- What the partner says ---

    fn receive(&mut self, label: u32, content: &[u8]) -> Result<(), LinkError> {
        let m = Message::decode(content).ok_or(LinkError::Invalid)?;
        match m {
            Message::Hello => {}
            Message::Start { kind, number, size, label: name } => {
                if self.arriving.iter().any(|a| a.kind == kind) || !kind.is_large() && size > MAX_IN_MEMORY {
                    return Err(LinkError::Invalid);
                }
                let a = Arriving {
                    kind,
                    number,
                    label: name,
                    size,
                    got: 0,
                    path: String::new(),
                    content: Vec::new(),
                    sum: Sum::default(),
                    unpacker: Unpacker::default(),
                    file: (String::new(), 0),
                };
                self.arriving.push(a);
                let i = self.arriving.len() - 1;
                if let Err(e) = self.prepare(i) {
                    self.finish_arriving(i, Err(e));
                    return Ok(());
                }
                if let (true, Some(c)) = (kind.is_large(), self.linked()) {
                    let a = &self.arriving[i];
                    self.connections[c].say(&Message::Have { kind, number, got: a.got, sum: a.sum.now() });
                }
                if size == 0 {
                    self.complete(i);
                }
            }
            Message::Data(kind, data) => {
                // Data can still be on its way after a failure.
                let Some(i) = self.arriving.iter().position(|a| a.kind == kind) else { return Ok(()) };
                let a = &mut self.arriving[i];
                let at = a.got;
                a.got += data.len() as u64;
                if a.got > a.size {
                    return Err(LinkError::Invalid);
                }
                let done = a.got == a.size;
                let saved = match kind {
                    Kind::File => files::write(&a.path, at, &data).map_err(|e| format!("{e}")),
                    Kind::Folder => a.unpack(&data),
                    _ => {
                        a.content.extend_from_slice(&data);
                        Ok(())
                    }
                };
                if let Err(e) = saved {
                    self.finish_arriving(i, Err(e));
                    return Ok(());
                }
                if kind.is_large() {
                    a.sum.add(&data);
                }
                if done {
                    self.complete(i);
                }
            }
            Message::Have { kind, number, got, sum } => {
                let started = |s: &&mut Sending| s.kind == kind && s.number == number && s.starting;
                if let Some(s) = self.sending.as_mut().filter(started) {
                    if got > s.left {
                        return Err(LinkError::Invalid);
                    }
                    (s.starting, s.left) = (false, s.left - got);
                    if let Some(to) = s.answer.take() {
                        let _ = to.try_send(&[&[0], &got.to_le_bytes()[..], &self.pairing.max(1).to_le_bytes(), &sum].concat());
                        let _ = to.close();
                    }
                }
            }
            Message::Result(Kind::File | Kind::Folder, number, result) => {
                match self.sending.take_if(|s| s.number == number && s.failed.is_none()) {
                    Some(s) if result.is_none() && s.ending => answer(s.answer, ""),
                    // It was faster than the program here, which will ask.
                    Some(s) if result.is_none() && s.left == 0 && !s.starting => {
                        self.sending = Some(Sending { done: true, ..s });
                    }
                    Some(s) => {
                        self.sending = Some(s);
                        self.sending_failed(result.as_deref().unwrap_or("the other device ended it"));
                    }
                    None => {}
                }
            }
            Message::Result(Kind::App, _, result) => {
                let name = self.partner.as_ref().map_or("", |p| &p.name);
                let text = match result {
                    None => format!("Continued on {name}"),
                    Some(e) => format!("{name}: {e}"),
                };
                self.notify(&text);
            }
            Message::Result(Kind::Clipboard, ..) => {}
            Message::Cancel(kind) => {
                if let Some(i) = self.arriving.iter().position(|a| a.kind == kind) {
                    self.give_up_arriving(i);
                }
                if self.kept.as_ref().is_some_and(|k| k.0.kind == kind) {
                    self.drop_kept();
                }
            }
            Message::Forget => {
                let name = self.partner.as_ref().map_or(String::new(), |p| p.name.clone());
                self.forget_partner();
                self.notify(&format!("{name} has ended the pairing"));
                if let Some(i) = self.connections.iter().position(|c| c.label == label) {
                    self.drop_connection(i);
                }
            }
        }
        Ok(())
    }

    /// Makes room on the disk for something large, or goes on with what there is of it.
    fn prepare(&mut self, i: usize) -> Outcome {
        if !self.arriving[i].kind.is_large() {
            return Ok(());
        }
        let new = &self.arriving[i];
        let same = |k: &(Arriving, u64)| (k.0.kind, k.0.size, &k.0.label) == (new.kind, new.size, &new.label);
        if let Some((old, _)) = self.kept.take_if(|k| same(k)) {
            let number = new.number;
            self.arriving[i] = Arriving { number, ..old };
            return Ok(());
        }
        self.drop_kept();
        let a = &mut self.arriving[i];
        let name = safe_name(&a.label).ok_or("not a valid file name")?;
        trees::make_folders(RECEIVED)?;
        a.path = files::join(RECEIVED, if a.kind == Kind::File { PARTIAL } else { PARTIAL_FOLDER });
        let free = files::usage().map_or(u64::MAX, |u| u.free_blocks * DISK_BLOCK as u64);
        if a.size > free {
            return Err(format!("not enough space for {name}"));
        }
        let created = if a.kind == Kind::File { files::create(&a.path) } else { files::make_folder(&a.path) };
        if created.is_err() {
            a.path.clear();
        }
        created.map_err(|e| format!("{e}"))
    }

    fn complete(&mut self, i: usize) {
        let a = &mut self.arriving[i];
        let result = match a.kind {
            Kind::Folder if !a.unpacker.is_complete() => Err("the folder is damaged".into()),
            Kind::File | Kind::Folder => {
                let is_file = a.kind == Kind::File;
                let to = if is_file { free_name(&a.label, RECEIVED) } else { free_folder(RECEIVED, &a.label) };
                let saved = files::rename(&a.path, &to).and_then(|_| files::sync());
                say(&to, saved).map(|_| {
                    a.path.clear(); // Not to be removed any more.
                    let name = files::file_name(&to);
                    let from = self.partner.as_ref().map_or("", |p| &p.name);
                    format!("Received {name} from {from}")
                })
            }
            Kind::Clipboard if !self.clipboard => Ok(String::new()),
            kind => {
                let content = core::mem::take(&mut a.content);
                let label = a.label.clone();
                let sent = match (self.subscriber, share(&content)) {
                    (Some(_), Ok(memory)) => {
                        let len = (content.len() as u32).to_le_bytes();
                        let m = [&[event::SHARED, kind as u8], &len[..], label.as_bytes()].concat();
                        self.events.push_back((m, Some(memory)));
                        Ok(String::new())
                    }
                    (None, _) => Err("the desktop does not run".into()),
                    (_, Err(_)) => Err("not enough memory".into()),
                };
                sent
            }
        };
        match result {
            Ok(text) => {
                if !text.is_empty() {
                    self.notify(&text);
                }
                self.finish_arriving(i, Ok(()));
            }
            Err(e) => self.finish_arriving(i, Err(e)),
        }
    }

    fn finish_arriving(&mut self, i: usize, result: Outcome) {
        let (kind, number) = (self.arriving[i].kind, self.arriving[i].number);
        self.give_up_arriving(i);
        let why = result.err().map(|e| e.chars().filter(|c| !c.is_control()).take(LONGEST_LABEL / 4).collect());
        if let Some(c) = self.linked() {
            self.connections[c].say(&Message::Result(kind, number, why));
        }
    }

    fn give_up_arriving(&mut self, i: usize) {
        self.arriving.remove(i).remove();
    }

    fn drop_kept(&mut self) {
        if let Some((old, _)) = self.kept.take() {
            old.remove();
        }
    }

    // --- What goes to the partner ---

    /// Adds content while there is room. A file and the clipboard take turns.
    fn pump(&mut self) {
        let Some(l) = self.linked() else { return };
        let c = &mut self.connections[l];
        if c.outbox.len() < FULL {
            if let Some(s) = self.sending.as_mut().filter(|s| !s.starting && !s.ending && s.failed.is_none()) {
                answer(s.answer.take(), "");
            }
        }
        while c.outbox.len() < FULL {
            let Some(s) = self.sharing.first_mut() else { return };
            match s.at {
                None => {
                    let (number, size) = (s.number, s.content.len() as u64);
                    c.say(&Message::Start { kind: s.kind, number, size, label: s.label.clone() });
                    s.at = Some(0);
                }
                Some(at) if at < s.content.len() => {
                    let end = (at + CHUNK).min(s.content.len());
                    c.say(&Message::Data(s.kind, s.content[at..end].into()));
                    s.at = Some(end);
                }
                Some(_) => drop(self.sharing.remove(0)),
            }
        }
    }

    fn share_with_partner(&mut self, kind: Kind, label: String, content: Vec<u8>) {
        if self.linked().is_none() || kind == Kind::Clipboard && !self.clipboard {
            return;
        }
        // Only the newest matters, unless a part of the old one was sent.
        self.sharing.retain(|s| s.kind != kind || s.at.is_some());
        self.last_number = self.last_number.wrapping_add(1);
        self.sharing.push(Sharing { kind, number: self.last_number, label, content, at: None });
    }

    fn sending_failed(&mut self, why: &str) {
        let Some(s) = &mut self.sending else { return };
        s.failed.get_or_insert(why.into());
        if s.answer.is_some() {
            answer(s.answer.take(), why);
            self.sending = None; // Its program knows now.
        }
    }

    /// The program that sends a file may have ended.
    fn look_after_sender(&mut self) {
        let (Some(s), Ok(running)) = (&self.sending, processes()) else { return };
        if !running.iter().any(|p| p.pid as u64 == s.owner) {
            self.cancel_sending();
        }
    }

    fn cancel_sending(&mut self) {
        let Some(s) = self.sending.take() else { return };
        answer(s.answer, "it was cancelled");
        if let (None, Some(l)) = (s.failed, self.linked()) {
            self.connections[l].say(&Message::Cancel(s.kind));
        }
    }

    /// Connections may end, so their places in the list are not valid afterwards.
    fn forget_partner(&mut self) {
        self.partner = None;
        self.pairing = self.pairing.wrapping_add(1);
        self.drop_kept();
        // Those that are just being opened with the old partner must not become the link.
        while let Some(i) = self.connections.iter().position(|c| {
            matches!(c.stage, Stage::Connecting(None) | Stage::Opening(_) | Stage::Called | Stage::Session(_, None))
        }) {
            self.drop_connection(i);
        }
        self.message.clear();
        let _ = files::remove(PARTNER);
        let _ = files::sync();
    }

    // --- Programs on this device ---

    fn request(&mut self, m: &[u8], r: &Received) {
        let Some((&op, data)) = m.split_first() else { return answer(r.cap, "") };
        let system = r.label == 0;
        let owner = system || r.label == role::OWNER;
        let result = match (op, r.cap) {
            (request::SUBSCRIBE, Some(events)) if system => {
                services::keep(m, Some(events));
                if let Some(old) = self.subscriber.replace(events) {
                    let _ = old.close();
                }
                self.drop_events();
                if let Some(name) = core::str::from_utf8(data).ok().filter(|n| !n.is_empty()) {
                    self.name = vayra_link::fitting(name).into();
                }
                if self.me.is_none() && self.load_at != u64::MAX {
                    self.load_at = 0;
                }
                self.tell_connected();
                return;
            }
            (request::SHARE, Some(memory)) if system => {
                self.share(data, memory);
                let _ = memory.close();
                return;
            }
            (request::GRANT, Some(to)) if system => {
                let role = data.first().map_or(role::SENDER, |r| *r as u32).max(role::SENDER);
                if let Ok(cap) = self.requests.label(role) {
                    let _ = to.try_send_with(&[], cap);
                    let _ = cap.close();
                }
                let _ = to.close();
                return;
            }
            (request::STATE, Some(to)) => {
                let mut state = self.state();
                if !owner {
                    // Whoever has the code can pair, which others may not.
                    state.code.clear();
                    state.found.clear();
                }
                let _ = to.try_send(state.encode().as_bytes());
                let _ = to.close();
                return;
            }
            (request::SEND_START, _) => match self.start_sending(data, r) {
                Ok(()) => return,
                Err(e) => Err(e),
            },
            (request::SEND_DATA | request::SEND_END, _) => match self.go_on_sending(op, data, r) {
                Ok(()) => return, // Answered later.
                Err(e) => Err(e),
            },
            _ if !owner => Err("not allowed".into()),
            (request::SHOW, _) => self.show(),
            (request::STOP, _) => {
                self.showing = None;
                self.message.clear();
                Ok(())
            }
            (request::ENTER, _) => self.enter(data),
            (request::FORGET, _) => {
                self.forget();
                Ok(())
            }
            (request::SHARE_CLIPBOARD, _) => self.switch_clipboard(data == [1]),
            _ => Err("not known".into()),
        };
        answer(r.cap, result.err().as_deref().unwrap_or(""));
    }

    fn state(&self) -> State {
        let now = time_ms();
        let pairing = |c: &Connection| match &c.stage {
            Stage::Connecting(code) => code.is_some(),
            Stage::Pairing(p) => !p.shows(),
            Stage::Session(_, partner) => partner.is_some(),
            _ => false,
        };
        State {
            trouble: self.trouble.clone(),
            partner: self.partner.as_ref().map_or(String::new(), |p| p.name.clone()),
            connected: self.linked().is_some(),
            clipboard: self.clipboard,
            code: self.showing.as_ref().map_or(String::new(), |s| s.code.clone()),
            found: self.found.iter().filter(|f| f.2 > now).map(|f| (f.0, f.1.clone())).collect(),
            pairing: self.connections.iter().any(pairing),
            message: self.message.clone(),
        }
    }

    fn may_pair(&self) -> Outcome {
        if self.me.is_none() {
            return Err(self.trouble.clone());
        }
        match &self.partner {
            Some(p) => Err(format!("already paired with {}; forget it first", p.name)),
            None => Ok(()),
        }
    }

    fn show(&mut self) -> Outcome {
        self.may_pair()?;
        let code = new_code(source).map_err(|_| "no random numbers")?;
        let until = time_ms() + SHOW_MS;
        self.showing = Some(Showing { code, wrong: 0, until });
        self.found.clear();
        self.message.clear();
        self.beacon_at = 0;
        Ok(())
    }

    fn enter(&mut self, data: &[u8]) -> Outcome {
        self.may_pair()?;
        let (to, code) = data.split_first_chunk::<4>().ok_or("no address")?;
        if code.len() != CODE_DIGITS || !code.iter().all(u8::is_ascii_digit) {
            return Err(format!("the code has {CODE_DIGITS} digits"));
        }
        if self.state().pairing {
            return Err("a code is being checked".into());
        }
        self.showing = None;
        self.message = "Checking the code ...".into();
        self.connect(*to, Some(String::from_utf8_lossy(code).into_owned()));
        Ok(())
    }

    fn forget(&mut self) {
        self.forget_partner();
        // Else it would go on looking for this device.
        if let Some(l) = self.linked() {
            self.connections[l].say(&Message::Forget);
            let mut c = self.connections.remove(l);
            c.until = Some(time_ms() + HANDSHAKE_MS);
            c.stage = Stage::Leaving;
            self.sending_failed(ENDED);
            self.sharing.clear();
            while !self.arriving.is_empty() {
                self.give_up_arriving(0);
            }
            self.connections.push(c);
        }
        self.tell_connected();
    }

    fn switch_clipboard(&mut self, on: bool) -> Outcome {
        if self.me.is_none() {
            return Err(self.trouble.clone());
        }
        let result = match on {
            true => files::remove(OWN_CLIPBOARD),
            false => files::create(OWN_CLIPBOARD),
        };
        match result {
            Err(FileError::Fs(FsError::NotFound)) if on => {}
            result => result.and_then(|_| files::sync()).map_err(|e| format!("{e}"))?,
        }
        self.clipboard = on;
        Ok(())
    }

    fn start_sending(&mut self, data: &[u8], r: &Received) -> Outcome {
        let owner = r.sender;
        let (kind, data) = data.split_first().ok_or("no kind")?;
        let kind = Kind::from_code(*kind).filter(|k| k.is_large()).ok_or("nothing that can be sent")?;
        let (size, data) = data.split_first_chunk::<8>().ok_or("no size")?;
        let (pairing, name) = data.split_first_chunk::<4>().ok_or("no pairing")?;
        if ![0, self.pairing.max(1)].contains(&u32::from_le_bytes(*pairing)) {
            return Err(ENDED.into());
        }
        let name = core::str::from_utf8(name).ok().and_then(safe_name).ok_or("not a valid file name")?;
        let Some(l) = self.linked() else {
            return Err(match &self.partner {
                Some(p) => format!("{} is not connected", p.name),
                None => "no device is paired; see Settings, Sutra Link".into(),
            });
        };
        if self.sending.as_ref().is_some_and(|s| s.failed.is_none()) {
            self.look_after_sender();
        }
        if self.sending.as_ref().is_some_and(|s| s.failed.is_none() && s.owner != owner) {
            return Err("another file is being sent".into());
        }
        self.cancel_sending();
        self.last_number = self.last_number.wrapping_add(1);
        let (number, size) = (self.last_number, u64::from_le_bytes(*size));
        self.connections[l].say(&Message::Start { kind, number, size, label: name.into() });
        self.sending = Some(Sending {
            owner,
            kind,
            number,
            left: size,
            answer: r.cap,
            starting: true,
            ending: false,
            done: false,
            failed: None,
        });
        self.look_at = time_ms() + LOOK_MS;
        Ok(())
    }

    fn go_on_sending(&mut self, op: u8, data: &[u8], r: &Received) -> Outcome {
        let l = self.linked();
        let Some(s) = self.sending.as_mut().filter(|s| s.owner == r.sender) else {
            return Err("nothing is being sent".into());
        };
        if let Some(e) = s.failed.take() {
            self.sending = None;
            return Err(e);
        }
        let fits = data.len() <= CHUNK && data.len() as u64 <= s.left;
        let ends = op == request::SEND_END;
        if !fits || s.answer.is_some() || s.ending || ends != data.is_empty() || ends && s.left > 0 {
            self.cancel_sending();
            return Err("not what was announced".into());
        }
        s.left -= data.len() as u64;
        if s.done && ends {
            answer(r.cap, "");
            self.sending = None;
            return Ok(());
        }
        s.answer = r.cap;
        s.ending = ends;
        let kind = s.kind;
        if let (false, Some(l)) = (ends, l) {
            self.connections[l].say(&Message::Data(kind, data.into()));
        }
        Ok(())
    }

    fn share(&mut self, data: &[u8], memory: Cap) {
        let Some((kind, rest)) = data.split_first() else { return };
        let Some((len, label)) = rest.split_first_chunk::<4>() else { return };
        let len = u32::from_le_bytes(*len);
        let (Some(kind), Ok(label)) = (Kind::from_code(*kind), core::str::from_utf8(label)) else { return };
        if len as u64 > MAX_IN_MEMORY {
            if kind == Kind::App || self.linked().is_some() && self.clipboard {
                self.notify("Too large for the other device");
            }
            return;
        }
        if let Some(content) = read_shared(memory, len as usize) {
            self.share_with_partner(kind, label.into(), content);
        }
    }

    // --- Events for the desktop ---

    fn tell_connected(&mut self) {
        let name = self.partner.as_ref().map_or("", |p| &p.name);
        let m = [&[event::CONNECTED, self.linked().is_some() as u8], name.as_bytes()].concat();
        self.events.push_back((m, None));
    }

    fn notify(&mut self, text: &str) {
        self.events.push_back(([&[event::NOTICE], text.as_bytes()].concat(), None));
    }

    fn drop_events(&mut self) {
        for (_, cap) in self.events.drain(..) {
            cap.map(Cap::close);
        }
    }

    fn send_events(&mut self) {
        let Some(to) = self.subscriber else { return self.drop_events() };
        while let Some((m, cap)) = self.events.front() {
            let sent = match cap {
                Some(cap) => to.try_send_with(m, *cap),
                None => to.try_send(m),
            };
            match sent {
                Err(SysError::WouldBlock) => return,
                Err(_) => {
                    // The desktop has ended. The next one will subscribe.
                    self.subscriber = None;
                    let _ = to.close();
                    return self.drop_events();
                }
                Ok(()) => {
                    if let Some((_, Some(cap))) = self.events.pop_front() {
                        let _ = cap.close();
                    }
                }
            }
        }
    }
}

fn answer(to: Option<Cap>, text: &str) {
    if let Some(to) = to {
        let _ = to.try_send(text.as_bytes());
        let _ = to.close();
    }
}
