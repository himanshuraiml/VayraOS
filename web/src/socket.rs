//! WebSocket (RFC 6455): a connection to a server that stays open. Everything that arrives
//! comes from a stranger.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use sha1::Digest;

use crate::base64;

/// Longest message that is taken.
const MAX_MESSAGE: usize = 16 << 20;

const TEXT: u8 = 1;
const DATA: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// The connection was closed without a reason, or it broke.
pub const NO_CODE: u16 = 1005;
pub const BROKEN: u16 = 1006;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Data(Vec<u8>),
    /// Has to be answered with a [`Message::Pong`] with the same content.
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// Code and reason.
    Close(u16, String),
}

/// What the server gets first. `host` is with its port, if that is not the usual one; `key`
/// is random. Values with line ends are left out.
pub fn request(host: &str, path: &str, origin: &str, cookies: &str, protocols: &str, key: &str) -> String {
    let mut out = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nUser-Agent: VayraOS\r\nSec-WebSocket-Version: 13\r\n");
    for (name, value) in [("Sec-WebSocket-Key", key), ("Origin", origin), ("Cookie", cookies), ("Sec-WebSocket-Protocol", protocols)] {
        if !value.is_empty() && !value.contains(['\r', '\n', '\0']) {
            out += &format!("{name}: {value}\r\n");
        }
    }
    out + "\r\n"
}

/// Checks the answer to that, up to the empty line. Returns the protocol that the server chose.
pub fn accepted(head: &str, protocols: &str, key: &str) -> Option<String> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.splitn(3, ' ');
    if !first.next()?.starts_with("HTTP/1.1") || first.next()? != "101" {
        return None;
    }
    let (mut upgrade, mut connection, mut proof, mut protocol) = (false, false, false, String::new());
    let expected = base64(&sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")));
    for line in lines.filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
            "connection" => connection |= value.split(',').any(|v| v.trim().eq_ignore_ascii_case("upgrade")),
            "sec-websocket-accept" => proof = value == expected,
            // None was asked for.
            "sec-websocket-extensions" if !value.is_empty() => return None,
            "sec-websocket-protocol" => {
                if !protocols.split(',').any(|p| p.trim() == value) {
                    return None;
                }
                protocol = value.into();
            }
            _ => {}
        }
    }
    (upgrade && connection && proof).then_some(protocol)
}

/// A message as it is sent. `mask` is random, so that nothing on the way takes the content
/// for something else.
pub fn encode(message: &Message, mask: [u8; 4]) -> Vec<u8> {
    let close;
    let (kind, data): (u8, &[u8]) = match message {
        Message::Text(t) => (TEXT, t.as_bytes()),
        Message::Data(d) => (DATA, d),
        Message::Ping(d) => (PING, d),
        Message::Pong(d) => (PONG, d),
        Message::Close(NO_CODE, _) => (CLOSE, &[]),
        Message::Close(code, reason) => {
            close = [&code.to_be_bytes()[..], reason.as_bytes()].concat();
            (CLOSE, &close)
        }
    };
    let mut out = Vec::from([0x80 | kind]);
    match data.len() {
        n @ 0..=125 => out.push(0x80 | n as u8),
        n @ 126..=0xFFFF => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(data.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

/// Puts together what arrives.
#[derive(Default)]
pub struct Reader {
    data: Vec<u8>,
    /// Kind and content of a message of which more parts follow.
    begun: Option<(u8, Vec<u8>)>,
}

impl Reader {
    pub fn add(&mut self, data: &[u8]) {
        self.data.extend_from_slice(data);
    }

    /// The next message, if all of it is there. An error is the code with which the connection
    /// is to be closed.
    pub fn next(&mut self) -> Result<Option<Message>, u16> {
        const WRONG: u16 = 1002;
        const NO_TEXT: u16 = 1007;
        const TOO_LONG: u16 = 1009;
        loop {
            let [first, second, ..] = self.data[..] else { return Ok(None) };
            let (last, kind) = (first & 0x80 != 0, first & 15);
            // Servers do not mask what they send, and no extension was agreed on.
            if first & 0x70 != 0 || second & 0x80 != 0 {
                return Err(WRONG);
            }
            let (head, len) = match second {
                126 => (4, self.data.get(2..4).map(|b| u16::from_be_bytes([b[0], b[1]]) as u64)),
                127 => (10, self.data.get(2..10).map(|b| u64::from_be_bytes(b.try_into().unwrap()))),
                n => (2, Some(n as u64)),
            };
            let Some(len) = len else { return Ok(None) };
            if kind >= 8 && (len > 125 || !last) {
                return Err(WRONG);
            }
            let begun = self.begun.as_ref().map_or(0, |b| b.1.len());
            if len > MAX_MESSAGE.saturating_sub(begun) as u64 {
                return Err(TOO_LONG);
            }
            let end = head + len as usize;
            let Some(content) = self.data.get(head..end) else { return Ok(None) };
            let content = content.to_vec();
            self.data.drain(..end);
            let text = |data| String::from_utf8(data).map_err(|_| NO_TEXT);
            match (kind, self.begun.take()) {
                (PING, b) => {
                    self.begun = b;
                    return Ok(Some(Message::Ping(content)));
                }
                (PONG, b) => {
                    self.begun = b;
                    return Ok(Some(Message::Pong(content)));
                }
                (CLOSE, _) if content.is_empty() => return Ok(Some(Message::Close(NO_CODE, String::new()))),
                (CLOSE, _) => {
                    let (code, reason) = content.split_first_chunk::<2>().ok_or(WRONG)?;
                    let code = u16::from_be_bytes(*code);
                    if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
                        return Err(WRONG);
                    }
                    return Ok(Some(Message::Close(code, text(reason.to_vec())?)));
                }
                (0, Some((kind, mut all))) => {
                    all.extend_from_slice(&content);
                    self.begun = Some((kind, all));
                }
                (TEXT | DATA, None) => self.begun = Some((kind, content)),
                _ => return Err(WRONG),
            }
            if last {
                return Ok(match self.begun.take() {
                    Some((TEXT, all)) => Some(Message::Text(text(all)?)),
                    Some((_, all)) => Some(Message::Data(all)),
                    None => None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    /// As a server sends it.
    fn plain(message: &Message) -> Vec<u8> {
        let mut out = encode(message, [0; 4]);
        out[1] &= 0x7F;
        let at = match out[1] { 126 => 4, 127 => 10, _ => 2 };
        out.drain(at..at + 4);
        out
    }

    #[test]
    fn beginning() {
        let text = request("a.com:81", "/live?x", "https://a.com", "a=b", "", KEY);
        assert!(text.starts_with("GET /live?x HTTP/1.1\r\nHost: a.com:81\r\n") && text.ends_with("Origin: https://a.com\r\nCookie: a=b\r\n\r\n"));
        assert!(!request("a", "/", "x\r\nEvil: 1", "", "", KEY).contains("Evil"));
        // The example of the standard.
        let good = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSec-WebSocket-Protocol: chat\r\n";
        assert_eq!(accepted(good, "soap, chat", KEY).as_deref(), Some("chat"));
        for (from, to) in [("101", "200"), ("s3p", "S3p"), ("WebSocket\r\n", "h2c\r\n"), (", Upgrade", ""), ("chat", "other"), ("Sec-WebSocket-Protocol: chat", "Sec-WebSocket-Extensions: x"), ("Upgrade: WebSocket", "nothing")] {
            assert_eq!(accepted(&good.replace(from, to), "soap, chat", KEY), None, "{to}");
        }
    }

    #[test]
    fn messages_in_pieces_of_any_size() {
        let all = [
            Message::Text("hé".into()), Message::Data(vec![0, 255]), Message::Text("x".repeat(126)), Message::Ping(vec![1]), Message::Pong(vec![]),
            Message::Data(vec![7; 70_000]), Message::Close(1000, "bye".into()), Message::Close(NO_CODE, String::new()),
        ];
        let bytes: Vec<u8> = all.iter().flat_map(plain).collect();
        for size in [1, 3, 1000, bytes.len()] {
            let (mut reader, mut got) = (Reader::default(), Vec::new());
            for part in bytes.chunks(size) {
                reader.add(part);
                while let Some(m) = reader.next().unwrap() {
                    got.push(m);
                }
            }
            assert_eq!(got, all);
        }
        // From the standard: "Hello" in two parts, with a ping between them.
        let mut reader = Reader::default();
        reader.add(&[0x01, 3, 0x48, 0x65, 0x6C, 0x89, 0, 0x80, 2, 0x6C, 0x6F]);
        assert_eq!((reader.next(), reader.next(), reader.next()), (Ok(Some(Message::Ping(vec![]))), Ok(Some(Message::Text("Hello".into()))), Ok(None)));
        assert_eq!(encode(&Message::Text("Hello".into()), [0x37, 0xFA, 0x21, 0x3D]), [0x81, 0x85, 0x37, 0xFA, 0x21, 0x3D, 0x7F, 0x9F, 0x4D, 0x51, 0x58]);
    }

    #[test]
    fn servers_that_break_the_rules() {
        for (bytes, code) in [
            (&[0xC1, 0][..], 1002), (&[0x81, 0x80], 1002), (&[0x83, 0], 1002), (&[0x80, 0], 1002), (&[0x01, 0, 0x81, 0], 1002), (&[0x09, 0], 1002),
            (&[0x89, 126, 0, 126], 1002), (&[0x88, 1, 3], 1002), (&[0x88, 2, 3, 0xED], 1002), (&[0x81, 1, 0xFF], 1007),
            (&[0x82, 127, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], 1009), (&[0x82, 127, 0, 0, 0, 0, 2, 0, 0, 0], 1009),
            (&[0x02, 1, 7, 0x80, 127, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], 1009),
        ] {
            let mut reader = Reader::default();
            reader.add(bytes);
            let result = core::iter::repeat_with(|| reader.next()).find(|r| !matches!(r, Ok(Some(_)))).unwrap();
            assert_eq!(result, Err(code), "{bytes:?}");
        }
    }
}
