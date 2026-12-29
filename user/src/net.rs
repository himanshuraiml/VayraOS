//! Connections to other computers. The network server (`netd`) does the work; programs
//! that were not given access to it have no way out.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::*;

/// Label of the capability that ordinary programs get: they can only connect to others.
pub const OUTGOING: u32 = 1;

/// From a program to the server. The first byte is the operation.
pub mod request {
    /// Port (`u16`), then host name or address (of IPv6 without brackets). Attached: where to send events.
    pub const CONNECT: u8 = 1;
    /// Connection (`u32`), then data. Attached: where to answer (empty) once it was taken.
    pub const SEND: u8 = 2;
    /// Connection (`u32`).
    pub const CLOSE: u8 = 3;
    /// Attached: where to send the status as text.
    pub const STATUS: u8 = 4;
    // The rest is refused to `OUTGOING`.
    /// Port (`u16`). Attached: where to send events. Takes one connection, which cannot come
    /// over IPv6: there the whole world could reach it.
    pub const LISTEN: u8 = 5;
    /// Port (`u16`). Attached: where to send `DATAGRAM` events. Replaces the one before.
    pub const DATAGRAMS: u8 = 6;
    /// Address (4 bytes), port (`u16`), then data.
    pub const SEND_DATAGRAM: u8 = 7;
    /// Whether it may use the network (1 or 0). Attached: where to answer with a label (`u32`)
    /// and a capability for one app. Apps themselves cannot ask for this.
    pub const APP: u8 = 8;
    /// Label (`u32`), and 1 or 0: whether that app may use the network from now on. If not,
    /// its connections end. Label 0 with 0: no app may. Attached: where to answer (empty) once
    /// this holds even if the server starts anew. Apps themselves cannot ask for this.
    pub const ALLOW: u8 = 9;
    /// From the server before: the last label, and those that may use the network. Whoever is
    /// not in it may not.
    pub const ALLOWED: u8 = 10;
}

/// From the server to a program, about one connection.
pub mod event {
    /// Connection number (`u32`), then the address of the other side (4 bytes, or 16 for IPv6).
    pub const OPENED: u8 = 1;
    /// Followed by the data.
    pub const DATA: u8 = 2;
    /// The other side will send nothing more.
    pub const ENDED: u8 = 3;
    /// Reason, see [`super::NetError`].
    pub const FAILED: u8 = 4;
    /// Address of the sender (4 bytes), then data.
    pub const DATAGRAM: u8 = 5;
    /// Connection number (`u32`): nobody has connected yet, but it can be closed.
    pub const LISTENING: u8 = 6;
}

/// Data per message.
pub const CHUNK: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NetError {
    /// This program may not use the network, or there is none.
    Unavailable,
    NoAddress,
    UnknownHost,
    Refused,
    /// No answer, or the connection broke.
    Lost,
    TooMany,
}

impl NetError {
    fn from_code(code: u8) -> Self {
        use NetError::*;
        let all = [Unavailable, NoAddress, UnknownHost, Refused, Lost, TooMany];
        all.into_iter().find(|e| *e as u8 == code).unwrap_or(Lost)
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "no permission to use the network, or no network",
            Self::NoAddress => "not connected to a network",
            Self::UnknownHost => "there is no computer with this name",
            Self::Refused => "the other computer refused the connection",
            Self::Lost => "the connection was lost",
            Self::TooMany => "too many connections",
        })
    }
}

/// A TCP connection. Not encrypted: see `tls.rs`.
pub struct Stream {
    server: Cap,
    events: Cap,
    id: u32,
    ended: bool,
}

impl Stream {
    pub fn connect(host: &str, port: u16, timeout_ms: u64) -> Result<Self, NetError> {
        let server = env::network().ok_or(NetError::Unavailable)?;
        let open = || {
            let both = endpoint()?;
            let (events, theirs) = (both.restrict(Rights::READ)?, both.restrict(Rights::WRITE)?);
            both.close()?;
            let m = [&[request::CONNECT], &port.to_le_bytes()[..], host.as_bytes()].concat();
            let sent = server.send_with(&m, theirs);
            theirs.close()?;
            sent.map(|_| events)
        };
        let events = open().map_err(|_: SysError| NetError::Unavailable)?;
        let mut stream = Self {
            server,
            events,
            id: 0,
            ended: false,
        };
        let mut buf = [0; 32];
        let n = stream.event(&mut buf, timeout_ms)?;
        match (buf[0], buf[1..n].first_chunk()) {
            (event::OPENED, Some(id)) => stream.id = u32::from_le_bytes(*id),
            _ => return Err(NetError::Lost),
        }
        Ok(stream)
    }

    fn event(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<usize, NetError> {
        let r = self.events.receive_within(buf, timeout_ms).map_err(|_| NetError::Lost)?;
        match buf[..r.len] {
            [event::FAILED, code, ..] => Err(NetError::from_code(code)),
            [] => Err(NetError::Lost),
            _ => Ok(r.len),
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), NetError> {
        for part in data.chunks(CHUNK) {
            let m = [&[request::SEND], &self.id.to_le_bytes()[..], part].concat();
            // No answer means that the connection is gone.
            match env::request(self.server, &m, &mut [0; 1]) {
                Ok(0) => {}
                _ => return Err(NetError::Lost),
            }
        }
        Ok(())
    }

    /// Adds received data to `out`. `false` if the other side has ended the connection.
    pub fn receive(&mut self, out: &mut Vec<u8>, timeout_ms: u64) -> Result<bool, NetError> {
        if self.ended {
            return Ok(false);
        }
        let mut buf = [0; CHUNK + 1];
        let n = self.event(&mut buf, timeout_ms)?;
        self.ended = buf[0] != event::DATA;
        if !self.ended {
            out.extend_from_slice(&buf[1..n]);
        }
        Ok(!self.ended)
    }

    /// Waits for received data or a message on `other`, which is returned with its content in
    /// `buf`. `None`: something was received; see [`Self::has_ended`].
    pub fn receive_or(&mut self, out: &mut Vec<u8>, other: Cap, buf: &mut [u8; crate::MAX_MESSAGE], wait: crate::Wait) -> Result<Option<crate::Received>, SysError> {
        let (r, is_other) = crate::receive_any(self.events, other, buf, wait)?;
        if is_other {
            return Ok(Some(r));
        }
        self.ended |= buf[0] != event::DATA || r.len == 0;
        if !self.ended {
            out.extend_from_slice(&buf[1..r.len]);
        }
        Ok(None)
    }

    pub fn has_ended(&self) -> bool {
        self.ended
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.server.send(&[&[request::CLOSE], &self.id.to_le_bytes()[..]].concat());
        let _ = self.events.close();
    }
}

/// How long the desktop waits for the server, which may be starting.
const PATIENCE_MS: u64 = 1000;

/// A way to the network for one app, and its label for [`allow`].
pub fn for_app(allowed: bool) -> Option<(Cap, u32)> {
    let mut label = [0; 4];
    let r = env::request_within(env::network()?, &[request::APP, allowed as u8], &mut label, PATIENCE_MS).ok()?;
    r.cap.map(|cap| (cap, u32::from_le_bytes(label)))
}

/// Changes at once whether an app may use the network. `false` if that is not certain: then it
/// has to be tried again. If nobody can use the network any more, there is nothing to change.
#[must_use]
pub fn allow(label: u32, allowed: bool) -> bool {
    let m = [&[request::ALLOW], &label.to_le_bytes()[..], &[allowed as u8]].concat();
    env::network().is_none_or(|to| {
        env::request_within(to, &m, &mut [0; 1], PATIENCE_MS).is_ok() || env::is_gone(to)
    })
}

/// No app that runs may use the network any more, for a desktop that does not know them.
#[must_use]
pub fn end_apps() -> bool {
    allow(0, false)
}

/// Addresses, routers and name servers, one per line.
pub fn status() -> Result<String, NetError> {
    let server = env::network().ok_or(NetError::Unavailable)?;
    let mut buf = [0; 512];
    let n = env::request(server, &[request::STATUS], &mut buf).map_err(|_| NetError::Unavailable)?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}
