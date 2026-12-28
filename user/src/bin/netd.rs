//! The network server: the only program that uses the network card. It gets an address,
//! looks up names and carries TCP connections and datagrams (all with smoltcp) for other
//! programs. Most of them can only connect to others; being reachable is for the system.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, dns, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{DnsQueryType, EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv4Cidr};
use vayra_user::net::{event, request, NetError, CHUNK};
use vayra_user::*;

entry!(main);

/// Each needs a capability for its events, and one more for a pending answer.
const MAX_CONNECTIONS: usize = 10;
const RECEIVE_BUFFER: usize = 64 * 1024;
const SEND_BUFFER: usize = 16 * 1024;
/// Data that is not acknowledged for this long means that the connection is dead.
const TIMEOUT: Duration = Duration::from_secs(20);
const KEEP_ALIVE: Duration = Duration::from_secs(10);
/// Datagrams, both waiting to be sent and to be read.
const DATAGRAMS: usize = 8;
const MAX_DATAGRAM: usize = 512;
/// How often to look whether the owners of connections still run.
const LOOK_MS: u64 = 2000;
/// How soon to offer data again to a program that is busy.
const RETRY_MS: u64 = 2;
/// Labels of apps begin after this one.
const BEFORE_APPS: u32 = 15;

struct Card {
    device: Cap,
    received: VecDeque<Vec<u8>>,
}

struct Rx(Vec<u8>);
struct Tx(Cap);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Tx {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = [0; MAX_FRAME];
        let result = f(&mut frame[..len]);
        // If the card is busy the frame is lost, as on any network, and sent again later.
        let _ = self.0.send_frame(&frame[..len]);
        result
    }
}

impl Device for Card {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx)> {
        Some((Rx(self.received.pop_front()?), Tx(self.device)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx> {
        Some(Tx(self.device))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = MAX_FRAME;
        c
    }
}

enum Stage {
    /// Nobody has connected yet.
    Listening,
    LookingUp(dns::QueryHandle),
    Connecting,
    Open,
    /// The owner is done; what it sent is still being delivered.
    Closing,
}

struct Connection {
    id: u32,
    owner: u64,
    /// Of the capability it was made with.
    label: u32,
    port: u16,
    socket: SocketHandle,
    stage: Stage,
    events: Cap,
    /// Data to send that does not fit yet, and where to say that it was taken.
    sending: Option<(Vec<u8>, Cap)>,
    /// An event the owner has no room for yet.
    held: Option<Vec<u8>>,
    /// The end was announced: nothing more to deliver.
    told_end: bool,
}

/// Own address, router and name servers.
type Lease = (Ipv4Cidr, Option<Ipv4Address>, Vec<IpAddress>);

struct Server<'a> {
    interface: Interface,
    sockets: SocketSet<'a>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    lease: Option<Lease>,
    /// Who wanted a connection before there was a lease, until this gives up.
    early: Vec<(Vec<u8>, Cap, u64, u32)>,
    give_up_at: u64,
    connections: Vec<Connection>,
    next_id: u32,
    datagrams: Option<(SocketHandle, Cap)>,
    clients: Cap,
    last_label: u32,
    /// Labels of the apps that may use the network.
    allowed: Vec<u32>,
    /// Labels that were changed since the start. What the server before had left, which may
    /// come later, does not count for them; nor for any if all were ended.
    changed: Vec<u32>,
    all_ended: bool,
    /// `init` has not taken the newest list yet.
    unsaved: bool,
}

fn now() -> Instant {
    Instant::from_millis(time_ms() as i64)
}

/// How long the network may take to give an address before that is an error.
const PATIENCE_MS: u64 = 5000;

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("netd: {e:?}");
            1
        }
    }
}

fn run() -> Result<u32, SysError> {
    let device = env::network_device().ok_or(SysError::Denied)?;
    let ready = env::ready().ok_or(SysError::Denied)?;
    let (frames, clients) = (endpoint()?, env::inbox().ok_or(SysError::Denied)?);
    let mac = device.listen_to_network(frames)?;
    let mut card = Card {
        device,
        received: VecDeque::new(),
    };
    let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
    let mut seed = [0; 8];
    // Makes connections hard to hijack by guessing their numbers.
    random(&mut seed).inspect_err(|_| eprintln!("netd: no source of random numbers"))?;
    config.random_seed = u64::from_le_bytes(seed);
    let interface = Interface::new(config, &mut card, now());
    let mut sockets = SocketSet::new(Vec::new());
    let dhcp = sockets.add(dhcpv4::Socket::new());
    let dns = sockets.add(dns::Socket::new(&[], Vec::new()));
    let mut s = Server {
        interface,
        sockets,
        dhcp,
        dns,
        lease: None,
        early: Vec::new(),
        give_up_at: time_ms() + PATIENCE_MS,
        connections: Vec::new(),
        next_id: 1,
        datagrams: None,
        clients,
        last_label: BEFORE_APPS.max(services::labels().start as u32),
        allowed: Vec::new(),
        changed: Vec::new(),
        all_ended: false,
        unsaved: false,
    };
    ready.send(&[])?;

    let mut buf = [0; MAX_MESSAGE];
    let mut look_at = 0;
    loop {
        s.interface.poll(now(), &mut card, &mut s.sockets);
        s.follow_lease();
        if s.lease.is_some() || time_ms() >= s.give_up_at {
            for (m, events, owner, label) in core::mem::take(&mut s.early) {
                s.connect(&m, events, owner, label);
            }
        }
        let busy = s.serve();
        // Serving may have made room or added data.
        s.interface.poll(now(), &mut card, &mut s.sockets);
        // Somebody who only listens costs nothing, so the machine can sleep.
        let active = s.connections.iter().any(|c| !matches!(c.stage, Stage::Listening));
        if time_ms() >= look_at && active {
            look_at = time_ms() + LOOK_MS;
            s.drop_abandoned();
        }

        let mut ms = s.interface.poll_delay(now(), &s.sockets).map_or(u64::MAX, |d| d.total_millis());
        if s.unsaved {
            s.save();
        }
        if busy || s.unsaved {
            ms = ms.min(RETRY_MS);
        }
        if active {
            ms = ms.min(LOOK_MS);
        }
        if !s.early.is_empty() {
            ms = ms.min(s.give_up_at.saturating_sub(time_ms()));
        }
        let mut wait = if ms == u64::MAX { Wait::Forever } else { Wait::Ms(ms) };
        for _ in 0..16 {
            match receive_any(frames, clients, &mut buf, wait) {
                Ok((r, false)) => take_frames(&buf[..r.len], &mut card.received),
                Ok((r, true)) => s.request(&buf[..r.len], &r),
                Err(SysError::TimedOut) => break,
                Err(e) => return Err(e),
            }
            wait = Wait::Never;
        }
    }
}

fn take_frames(m: &[u8], to: &mut VecDeque<Vec<u8>>) {
    let mut rest = m.get(8..).unwrap_or(&[]);
    while let Some((len, after)) = rest.split_first_chunk::<2>() {
        let Some((frame, next)) = after.split_at_checked(u16::from_le_bytes(*len) as usize) else {
            return;
        };
        to.push_back(frame.to_vec());
        rest = next;
    }
}

fn new_socket() -> tcp::Socket<'static> {
    let buffer = |n| tcp::SocketBuffer::new(alloc::vec![0; n]);
    let mut socket = tcp::Socket::new(buffer(RECEIVE_BUFFER), buffer(SEND_BUFFER));
    socket.set_timeout(Some(TIMEOUT));
    socket.set_keep_alive(Some(KEEP_ALIVE));
    socket
}

fn refuse(events: Cap, why: NetError) {
    let _ = events.try_send(&[event::FAILED, why as u8]);
    let _ = events.close();
}

impl Server<'_> {
    fn follow_lease(&mut self) {
        let change: Option<Lease> = match self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
            None => return,
            Some(dhcpv4::Event::Deconfigured) => None,
            Some(dhcpv4::Event::Configured(c)) => {
                Some((c.address, c.router, c.dns_servers.iter().map(|a| IpAddress::Ipv4(*a)).collect()))
            }
        };
        self.interface.update_ip_addrs(|all| {
            all.clear();
            if let Some((address, ..)) = &change {
                let _ = all.push(IpCidr::Ipv4(*address));
            }
        });
        let routes = self.interface.routes_mut();
        match change.as_ref().and_then(|c| c.1) {
            Some(router) => drop(routes.add_default_ipv4_route(router)),
            None => drop(routes.remove_default_ipv4_route()),
        }
        let servers = change.as_ref().map_or(&[][..], |c| &c.2);
        let first = &servers[..servers.len().min(smoltcp::config::DNS_MAX_SERVER_COUNT)];
        self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(first);
        self.lease = change;
    }

    fn status(&self) -> String {
        let Some((address, router, servers)) = &self.lease else {
            return "Not connected\n".into();
        };
        let mut text = format!("Address  {address}\n");
        if let Some(r) = router {
            text += &format!("Router   {r}\n");
        }
        for s in servers {
            text += &format!("Names    {s}\n");
        }
        text
    }

    fn request(&mut self, m: &[u8], received: &Received) {
        let (cap, sender) = (received.cap, received.sender);
        let Some((&op, rest)) = m.split_first() else { return };
        let number = rest.split_first_chunk::<4>().map(|(id, data)| (u32::from_le_bytes(*id), data));
        let mine = |s: &Self, id| s.connections.iter().position(|c| c.id == id && c.owner == sender);
        let label = received.label;
        let is_app = label > BEFORE_APPS;
        let unused = match (op, cap) {
            (request::CONNECT, Some(events)) if !self.may_connect(label) => return refuse(events, NetError::Unavailable),
            (request::STATUS, cap) if !self.may_connect(label) => cap,
            (request::CONNECT, Some(events)) => return self.connect(rest, events, sender, label),
            (request::APP, Some(answer)) if !is_app => {
                self.add_app(rest == [1], answer);
                Some(answer)
            }
            (request::ALLOW, cap) if !is_app => {
                if let Some((label, allowed)) = number {
                    self.allow(label, allowed == [1]);
                }
                // Else closing it says that this is not certain.
                if let Some(answer) = cap.filter(|_| number.is_some() && !self.unsaved) {
                    let _ = answer.try_send(&[]);
                }
                cap
            }
            (request::ALLOWED, cap) if label == 0 => {
                let mut numbers = rest.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
                self.last_label = self.last_label.max(numbers.next().unwrap_or(0));
                if !self.all_ended {
                    let changed = &self.changed;
                    self.allowed.extend(numbers.filter(|l| !changed.contains(l)));
                }
                if self.all_ended || !self.changed.is_empty() {
                    self.save();
                }
                cap
            }
            (request::SEND, Some(answer)) => {
                if let Some((i, data)) = number.and_then(|(id, data)| Some((mine(self, id)?, data))) {
                    let c = &mut self.connections[i];
                    if c.sending.is_none() && matches!(c.stage, Stage::Open) {
                        c.sending = Some((data.to_vec(), answer));
                        return;
                    }
                }
                Some(answer) // Closing it says no.
            }
            (request::LISTEN, Some(events)) if label == 0 => {
                return self.listen(rest, events, sender);
            }
            (request::DATAGRAMS, Some(events)) if label == 0 => {
                return self.take_datagrams(rest, events);
            }
            (request::SEND_DATAGRAM, cap) if label == 0 => {
                self.send_datagram(rest);
                cap
            }
            (request::CLOSE, cap) => {
                if let Some(i) = number.and_then(|(id, _)| mine(self, id)) {
                    self.finish(i);
                }
                cap
            }
            (request::STATUS, Some(answer)) => {
                let _ = answer.try_send(self.status().as_bytes());
                Some(answer)
            }
            (_, cap) => cap,
        };
        if let Some(cap) = unused {
            let _ = cap.close();
        }
    }

    fn may_connect(&self, label: u32) -> bool {
        label <= BEFORE_APPS || self.allowed.contains(&label)
    }

    fn add_app(&mut self, allowed: bool, answer: Cap) {
        if self.last_label as u64 >= services::labels().end {
            return;
        }
        self.last_label += 1;
        let label = self.last_label;
        if let Ok(cap) = self.clients.label(label) {
            self.allow(label, allowed);
            let _ = answer.try_send_with(&label.to_le_bytes(), cap);
            let _ = cap.close();
        }
    }

    /// Label 0: all apps.
    fn allow(&mut self, label: u32, allowed: bool) {
        let is_meant = |l: u32| if label == 0 { l > BEFORE_APPS } else { l == label };
        if label == 0 {
            self.all_ended = true;
        } else if !self.changed.contains(&label) {
            self.changed.push(label);
        }
        self.allowed.retain(|l| !is_meant(*l));
        if allowed && label != 0 {
            self.allowed.push(label);
        } else {
            for (_, events, ..) in self.early.extract_if(.., |e| is_meant(e.3)) {
                refuse(events, NetError::Unavailable);
            }
            for i in (0..self.connections.len()).rev() {
                if is_meant(self.connections[i].label) {
                    self.break_off(i);
                }
            }
        }
        self.save();
    }

    /// Leaves the list for the next server.
    fn save(&mut self) {
        let mut m = Vec::from([request::ALLOWED]);
        m.extend_from_slice(&self.last_label.to_le_bytes());
        self.allowed.iter().for_each(|l| m.extend_from_slice(&l.to_le_bytes()));
        self.unsaved = !(0..20).any(|i| {
            if i > 0 {
                sleep_ms(RETRY_MS);
            }
            services::keep(&m, None)
        });
    }

    fn connect(&mut self, m: &[u8], events: Cap, owner: u64, label: u32) {
        let too_early = self.lease.is_none() && time_ms() < self.give_up_at;
        if too_early && self.early.len() < MAX_CONNECTIONS {
            return self.early.push((m.to_vec(), events, owner, label));
        }
        let start = |s: &mut Self| {
            let (port, host) = m.split_first_chunk::<2>().ok_or(NetError::UnknownHost)?;
            let host = core::str::from_utf8(host).map_err(|_| NetError::UnknownHost)?;
            if s.connections.len() >= MAX_CONNECTIONS {
                return Err(NetError::TooMany);
            }
            if s.lease.is_none() {
                return Err(NetError::NoAddress);
            }
            let port = u16::from_le_bytes(*port);
            let socket = s.sockets.add(new_socket());
            let stage = match host.parse::<Ipv4Address>() {
                Ok(address) => s.open(socket, address.into(), port).map(|_| Stage::Connecting),
                Err(_) => {
                    let dns = s.sockets.get_mut::<dns::Socket>(s.dns);
                    let query = dns.start_query(s.interface.context(), host, DnsQueryType::A);
                    query.map(Stage::LookingUp).map_err(|_| NetError::UnknownHost)
                }
            };
            match stage {
                Ok(stage) => Ok((socket, stage, port)),
                Err(e) => {
                    s.sockets.remove(socket);
                    Err(e)
                }
            }
        };
        match start(self) {
            Ok((socket, stage, port)) => self.add(socket, stage, port, events, owner, label),
            Err(e) => refuse(events, e),
        }
    }

    fn add(&mut self, socket: SocketHandle, stage: Stage, port: u16, events: Cap, owner: u64, label: u32) {
        self.connections.push(Connection {
            id: self.next_id,
            owner,
            label,
            port,
            socket,
            stage,
            events,
            sending: None,
            held: None,
            told_end: false,
        });
        self.next_id = self.next_id.wrapping_add(1);
    }

    fn listen(&mut self, m: &[u8], events: Cap, owner: u64) {
        self.drop_abandoned(); // Else one that ended would still be called.
        if self.connections.len() >= MAX_CONNECTIONS {
            return refuse(events, NetError::TooMany);
        }
        let port = m.try_into().map_or(0, u16::from_le_bytes);
        let mut socket = new_socket();
        if socket.listen(port).is_err() {
            return refuse(events, NetError::Unavailable);
        }
        let told = [&[event::LISTENING], &self.next_id.to_le_bytes()[..]].concat();
        if events.try_send(&told).is_err() {
            return refuse(events, NetError::Unavailable);
        }
        let socket = self.sockets.add(socket);
        self.add(socket, Stage::Listening, port, events, owner, 0);
    }

    fn take_datagrams(&mut self, m: &[u8], events: Cap) {
        if let Some((socket, before)) = self.datagrams.take() {
            self.sockets.remove(socket);
            let _ = before.close();
        }
        let buffer = || {
            let about = alloc::vec![udp::PacketMetadata::EMPTY; DATAGRAMS];
            udp::PacketBuffer::new(about, alloc::vec![0; DATAGRAMS * MAX_DATAGRAM])
        };
        let mut socket = udp::Socket::new(buffer(), buffer());
        if socket.bind(m.try_into().map_or(0, u16::from_le_bytes)).is_err() {
            return refuse(events, NetError::Unavailable);
        }
        self.datagrams = Some((self.sockets.add(socket), events));
    }

    /// Lost if there is no network or no room, as datagrams may be.
    fn send_datagram(&mut self, m: &[u8]) {
        let Some((address, rest)) = m.split_first_chunk::<4>() else { return };
        let Some((port, data)) = rest.split_first_chunk::<2>() else { return };
        if let (Some((socket, _)), Some(_)) = (&self.datagrams, &self.lease) {
            let to = (IpAddress::Ipv4(Ipv4Address::from(*address)), u16::from_le_bytes(*port));
            let _ = self.sockets.get_mut::<udp::Socket>(*socket).send_slice(data, to);
        }
    }

    fn deliver_datagrams(&mut self) {
        let Some((socket, events)) = &self.datagrams else { return };
        let socket = self.sockets.get_mut::<udp::Socket>(*socket);
        while let Ok((data, from)) = socket.recv() {
            let IpAddress::Ipv4(address) = from.endpoint.addr;
            let m = [&[event::DATAGRAM], &address.octets()[..], data].concat();
            let _ = events.try_send(&m);
        }
    }

    fn open(&mut self, socket: SocketHandle, address: IpAddress, port: u16) -> Result<(), NetError> {
        let mut r = [0; 2];
        random(&mut r).map_err(|_| NetError::Unavailable)?;
        let in_use = |p: u16, s: &Self| {
            s.connections.iter().any(|c| {
                let local = s.sockets.get::<tcp::Socket>(c.socket).local_endpoint();
                local.is_some_and(|l| l.port == p)
            })
        };
        let mut local = 49152 | u16::from_le_bytes(r);
        while in_use(local, self) {
            local = 49152 | local.wrapping_add(1);
        }
        let socket = self.sockets.get_mut::<tcp::Socket>(socket);
        socket.connect(self.interface.context(), (address, port), local).map_err(|_| NetError::UnknownHost)
    }

    /// Moves every connection forward. `true` if a program has no room for its data.
    fn serve(&mut self) -> bool {
        self.deliver_datagrams();
        let mut busy = false;
        let mut i = 0;
        while i < self.connections.len() {
            match self.serve_one(i) {
                Ok(waits) => {
                    busy |= waits;
                    i += 1;
                }
                Err(e) => {
                    if let Some(e) = e {
                        let _ = self.connections[i].events.try_send(&[event::FAILED, e as u8]);
                    }
                    self.forget(i);
                }
            }
        }
        busy
    }

    /// `Err`: the connection is over, and if so for what reason.
    fn serve_one(&mut self, i: usize) -> Result<bool, Option<NetError>> {
        let c = &mut self.connections[i];
        if let Stage::LookingUp(query) = c.stage {
            let dns = self.sockets.get_mut::<dns::Socket>(self.dns);
            let address = match dns.get_query_result(query) {
                Err(dns::GetQueryResultError::Pending) => return Ok(false),
                Err(_) => None,
                Ok(all) => all.first().copied(),
            };
            c.stage = Stage::Connecting; // The query is over in any case.
            let (socket, port) = (c.socket, c.port);
            self.open(socket, address.ok_or(Some(NetError::UnknownHost))?, port).map_err(Some)?;
            return Ok(false);
        }
        let socket = self.sockets.get_mut::<tcp::Socket>(c.socket);
        match c.stage {
            Stage::Listening | Stage::Connecting => match socket.state() {
                tcp::State::Closed => return Err(Some(NetError::Refused)),
                tcp::State::Listen | tcp::State::SynSent | tcp::State::SynReceived => return Ok(false),
                _ => {
                    let address = match socket.remote_endpoint() {
                        Some(IpEndpoint { addr: IpAddress::Ipv4(a), .. }) => a.octets(),
                        None => return Err(Some(NetError::Lost)),
                    };
                    c.held = Some([&[event::OPENED], &c.id.to_le_bytes()[..], &address].concat());
                    c.stage = Stage::Open;
                }
            },
            Stage::Closing => {
                // Whatever still arrives is of no interest.
                let _ = socket.recv(|data| (data.len(), ()));
                return if socket.is_open() { Ok(false) } else { Err(None) };
            }
            _ => {}
        }
        let mut busy = false;
        if let Some((data, answer)) = &mut c.sending {
            if socket.can_send() {
                let n = socket.send_slice(data).map_err(|_| Some(NetError::Lost))?;
                data.drain(..n);
            }
            if data.is_empty() {
                // Some programs collect answers and events in one place, which may be full.
                if answer.try_send(&[]) == Err(SysError::WouldBlock) {
                    busy = true;
                } else {
                    let _ = answer.close();
                    c.sending = None;
                }
            }
        }
        loop {
            if c.held.is_none() && !c.told_end {
                if socket.can_recv() {
                    let mut data = alloc::vec![0; 1 + CHUNK];
                    data[0] = event::DATA;
                    let n = socket.recv_slice(&mut data[1..]).map_err(|_| Some(NetError::Lost))?;
                    data.truncate(1 + n);
                    c.held = Some(data);
                } else if !socket.may_recv() {
                    // Ended by the other side, unless it broke off.
                    if socket.state() == tcp::State::Closed {
                        return Err(Some(NetError::Lost));
                    }
                    c.held = Some(Vec::from([event::ENDED]));
                    c.told_end = true;
                }
            }
            let Some(m) = &c.held else { return Ok(busy) };
            match c.events.try_send(m) {
                Err(SysError::WouldBlock) => return Ok(true),
                Err(_) => {
                    socket.abort(); // The program is gone.
                    return Err(None);
                }
                Ok(()) => c.held = None,
            }
        }
    }

    /// The owner needs the connection no longer.
    fn finish(&mut self, i: usize) {
        let c = &mut self.connections[i];
        if !matches!(c.stage, Stage::Open) {
            return self.forget(i);
        }
        c.stage = Stage::Closing;
        self.sockets.get_mut::<tcp::Socket>(c.socket).close();
    }

    /// Ends a connection that is not allowed any more, and tells both sides.
    fn break_off(&mut self, i: usize) {
        let c = &mut self.connections[i];
        let _ = c.events.try_send(&[event::FAILED, NetError::Unavailable as u8]);
        if !matches!(c.stage, Stage::Open | Stage::Closing) {
            return self.forget(i);
        }
        if let Some((_, answer)) = c.sending.take() {
            let _ = answer.close();
        }
        c.stage = Stage::Closing;
        // The other side hears of it with the next poll; then it is forgotten.
        self.sockets.get_mut::<tcp::Socket>(c.socket).abort();
    }

    fn forget(&mut self, i: usize) {
        let c = self.connections.remove(i);
        if let Stage::LookingUp(query) = c.stage {
            self.sockets.get_mut::<dns::Socket>(self.dns).cancel_query(query);
        }
        self.sockets.remove(c.socket);
        let _ = c.events.close();
        if let Some((_, answer)) = c.sending {
            let _ = answer.close();
        }
    }

    fn drop_abandoned(&mut self) {
        let Ok(running) = processes() else { return };
        for i in (0..self.connections.len()).rev() {
            let c = &self.connections[i];
            let gone = !running.iter().any(|p| p.pid as u64 == c.owner);
            if gone && !matches!(c.stage, Stage::Closing) {
                self.finish(i);
            }
        }
    }
}
