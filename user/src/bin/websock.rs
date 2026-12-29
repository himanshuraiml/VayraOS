//! `websock`: keeps one WebSocket open for a script of a page. Started by the Browser only; it
//! has no access to files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::http::{Extras, Open, Url};
use vayra_user::scripts::{read_bytes, send_bytes};
use vayra_user::sockets::{CLOSE, DATA, HELLO, OPENED, TEXT};
use vayra_user::*;
use vayra_web::socket::{accepted, encode, request, Message, Reader, BROKEN};

entry!(main);

/// So long the server has to agree to the end.
const CLOSE_MS: u64 = 3000;
/// Without news it looks this often whether the Browser is still there.
const LOOK_MS: u64 = 30_000;

fn main(_: u64) -> u32 {
    let (Some(to), Some(address)) = (env::console(), env::args().get(1)) else { return 1 };
    let extras = env::take_state().and_then(|s| Extras::decode(&s)).unwrap_or_default();
    // Without an end that both have agreed on, the script does not learn why.
    let (code, reason) = run(address, &extras, to).unwrap_or((BROKEN, String::new()));
    let end = [&code.to_le_bytes()[..], &[(code != BROKEN) as u8], reason.as_bytes()].concat();
    send_bytes(to, CLOSE, &end, true).is_err() as u32
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    random(&mut bytes).ok()?;
    Some(bytes)
}

/// Returns the code and the reason with which it ended; `None` if it broke.
fn run(address: &str, extras: &Extras, to: Cap) -> Option<(u16, String)> {
    let url = Url::parse(address)?;
    let key = vayra_web::base64(&random_bytes::<16>()?);
    let origin = url.origin();
    let host = origin.split_once("://")?.1;
    let first = request(host, &url.path, &extras.origin, &extras.cookies, &extras.method, &key);
    let (mut server, head) = Open::new(&url, &first).ok()?;
    let protocol = accepted(&head, &extras.method, &key)?;

    let both = endpoint().ok()?;
    let inbox = both.restrict(Rights::READ).ok()?;
    let theirs = both.restrict(Rights::WRITE).ok()?;
    both.close().ok()?;
    to.send_with(&[HELLO, 0], theirs).ok()?;
    theirs.close().ok()?;
    send_bytes(to, OPENED, protocol.as_bytes(), true).ok()?;

    let mut reader = Reader::default();
    let mut buf = [0; MAX_MESSAGE];
    // What the script gave as reason, and until when it waits for the server.
    let mut closing: Option<(u64, u16, String)> = None;
    let mut say = |server: &mut Open, m: &Message| server.send(&encode(m, random_bytes()?)).ok();
    loop {
        let wait = match &closing {
            Some((until, code, reason)) if time_ms() >= *until => return Some((*code, reason.clone())),
            Some((until, ..)) => Wait::Ms(until - time_ms()),
            None => Wait::Ms(LOOK_MS),
        };
        let mut data = Vec::new();
        let (message, ended) = server.receive_or(&mut data, inbox, &mut buf, wait).ok()?;
        if let Some(r) = message {
            let read = read_bytes(&buf[..r.len], r.cap);
            if let Some(cap) = r.cap {
                let _ = cap.close();
            }
            let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
            match read {
                _ if closing.is_some() => {}
                Some((TEXT, content)) => say(&mut server, &Message::Text(text(content)))?,
                Some((DATA, content)) => say(&mut server, &Message::Data(content))?,
                Some((CLOSE, content)) => {
                    let (code, reason) = content.split_first_chunk::<2>()?;
                    let (code, reason) = (u16::from_le_bytes(*code), text(reason.to_vec()));
                    say(&mut server, &Message::Close(code, reason.clone()))?;
                    closing = Some((time_ms() + CLOSE_MS, code, reason));
                }
                _ => {}
            }
            continue;
        }
        if data.is_empty() && to.try_send(&[0, 0]) == Err(SysError::Closed) {
            return None;
        }
        reader.add(&data);
        loop {
            match reader.next() {
                Ok(None) => break,
                Ok(Some(Message::Text(t))) if closing.is_none() => send_bytes(to, TEXT, t.as_bytes(), true).ok()?,
                Ok(Some(Message::Data(d))) if closing.is_none() => send_bytes(to, DATA, &d, true).ok()?,
                Ok(Some(Message::Ping(d))) => say(&mut server, &Message::Pong(d))?,
                Ok(Some(Message::Close(code, reason))) => {
                    if closing.is_none() {
                        say(&mut server, &Message::Close(code, String::new()));
                    }
                    return Some((code, reason));
                }
                Ok(Some(_)) => {}
                Err(code) => {
                    say(&mut server, &Message::Close(code, String::new()));
                    return None;
                }
            }
        }
        if ended {
            return None;
        }
    }
}
