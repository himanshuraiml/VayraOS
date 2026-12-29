extern crate std;

use super::message::{safe_name, Kind, Message, CHUNK};
use super::*;
use std::io::Read;

fn source(out: &mut [u8]) -> Result<(), ()> {
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(out)).map_err(|_| ())
}

fn one(frame: &[u8]) -> Vec<u8> {
    let mut f = Frames::default();
    f.push(frame);
    let frame = f.next().unwrap().unwrap();
    assert!(f.next().unwrap().is_none());
    frame
}

struct Device {
    id: Identity,
    partner: Partner,
    session: Session,
}

/// Pairs over a connection where `meddle(number, frame)` may change what is sent.
fn pair(shown: &str, typed: &str, mut meddle: impl FnMut(usize, &mut Vec<u8>)) -> Result<(Device, Device), LinkError> {
    let (la, ph) = (Identity::new(source)?, Identity::new(source)?);
    let (mut a, first_a) = Pairing::start(&ph, "Phone", typed, true)?;
    let (mut b, first_b) = Pairing::start(&la, "Laptop", shown, false)?;
    let mut n = 0;
    let mut pass = |frame: Vec<u8>| {
        let mut f = one(&frame);
        meddle(n, &mut f);
        n += 1;
        f
    };
    let (first_a, first_b) = (pass(first_a), pass(first_b));
    let Paired::Send(empty) = b.receive(&first_a)? else { panic!() };
    assert!(empty.is_empty());
    let Paired::Send(m1) = a.receive(&first_b)? else { panic!() };
    let Paired::Send(m2) = b.receive(&pass(m1))? else { panic!() };
    let Paired::Done(m3, partner, session) = a.receive(&pass(m2))? else { panic!() };
    let phone = Device { id: ph, partner, session };
    let Paired::Done(rest, partner, session) = b.receive(&pass(m3))? else { panic!() };
    assert!(rest.is_empty());
    Ok((Device { id: la, partner, session }, phone))
}

#[test]
fn long_names_are_cut() {
    assert_eq!(crate::fitting("Laptop"), "Laptop");
    let long = "\u{939}".repeat(20);
    assert_eq!(crate::fitting(&long), "\u{939}".repeat(13));
}

#[test]
fn pairing_makes_partners() {
    let (mut l, mut p) = pair("012345", "012345", |_, _| ()).ok().unwrap();
    assert_eq!((l.partner.name.as_str(), p.partner.name.as_str()), ("Phone", "Laptop"));
    assert!(l.partner.public == p.id.public() && p.partner.public == l.id.public());
    assert!(l.partner.secret == p.partner.secret && l.partner.secret != [0; 32]);
    for text in [&b"first"[..], b"second"] {
        assert_eq!(l.session.open(&one(&p.session.seal(text).unwrap())).unwrap(), text);
        assert_eq!(p.session.open(&one(&l.session.seal(text).unwrap())).unwrap(), text);
    }
    assert!(Partner::decode(&l.partner.encode()).unwrap() == l.partner);
}

#[test]
fn a_wrong_code_is_refused_by_the_device_that_shows_it() {
    assert_eq!(pair("012345", "012346", |_, _| ()).err(), Some(LinkError::Refused));
}

#[test]
fn changing_any_byte_ends_the_pairing() {
    let mut lengths = Vec::new();
    assert!(pair("1", "1", |_, f| lengths.push(f.len())).is_ok());
    for (n, len) in lengths.into_iter().enumerate() {
        for at in (0..len).step_by(7).chain([len - 1]) {
            assert!(pair("1", "1", |i, f| if i == n { f[at] ^= 1 }).is_err(), "frame {n}, byte {at}");
        }
    }
}

#[test]
fn only_partners_get_a_session() {
    let (l, p) = pair("1", "1", |_, _| ()).ok().unwrap();
    let (opening, first) = Opening::connect(&p.id, &p.partner).unwrap();
    let first = one(&first);
    let (mut sl, answer) = Opening::accept(&l.id, &l.partner, &first).unwrap();
    let mut sp = opening.finish(&one(&answer)).unwrap();
    let frame = one(&sp.seal(b"hello").unwrap());
    let mut changed = frame.clone();
    changed[3] ^= 1;
    assert!(sl.open(&changed).is_err());
    assert_eq!(sl.open(&frame).unwrap(), b"hello");
    assert!(sl.open(&frame).is_err(), "a repeated frame");

    // A stranger who knows the public key of the laptop.
    let stranger = Identity::new(source).unwrap();
    let (_, first) = Opening::connect(&stranger, &p.partner).unwrap();
    assert_eq!(Opening::accept(&l.id, &l.partner, &one(&first)).err(), Some(LinkError::Refused));
    // Somebody who answers instead of the laptop.
    let (_, first) = Opening::connect(&p.id, &p.partner).unwrap();
    assert!(Opening::accept(&stranger, &l.partner, &one(&first)).is_err());
    // Repeating an old start gets an answer, but no session that can be used.
    let (mut old, _) = Opening::accept(&l.id, &l.partner, &one(&first)).unwrap();
    assert!(old.open(&frame).is_err());
}

#[test]
fn only_the_partner_recognizes_a_beacon() {
    let (l, p) = pair("1", "1", |_, _| ()).ok().unwrap();
    let (other, _) = pair("1", "1", |_, _| ()).ok().unwrap();
    let b = Beacon::here(&p.id, &p.partner).unwrap();
    let b = Beacon::decode(&b.encode()).unwrap();
    assert!(b.is_from(&l.partner) && !b.is_from(&p.partner) && !b.is_from(&other.partner));
    let mut changed = b.encode();
    changed[12] ^= 1;
    assert!(!Beacon::decode(&changed).unwrap().is_from(&l.partner));
    assert!(b != Beacon::here(&p.id, &p.partner).unwrap());
    let show = Beacon::Pairing("Phone".into());
    assert_eq!(Beacon::decode(&show.encode()), Some(show));
    for bad in [&b""[..], b"VayraOS1", b"VayraOS1P", b"VayraOS1Pa\n", b"VayraOS1H123", b"other"] {
        assert_eq!(Beacon::decode(bad), None);
    }
}

#[test]
fn frames_survive_any_splitting_and_have_a_limit() {
    let stream = [framed(b"one"), framed(b""), framed(&[7; 4000])].concat();
    for step in [1, 2, 3, 1000, 9999] {
        let (mut f, mut got) = (Frames::default(), Vec::new());
        for part in stream.chunks(step) {
            f.push(part);
            while let Some(frame) = f.next().unwrap() {
                got.push(frame);
            }
        }
        assert_eq!(got, [b"one".to_vec(), Vec::new(), vec![7; 4000]]);
    }
    let mut f = Frames::default();
    f.push(&[0xFF, 0xFF]);
    assert!(f.next().is_err());
}

#[test]
fn messages_keep_their_meaning_and_nonsense_is_refused() {
    let all = [
        Message::Hello,
        Message::Start { kind: Kind::App, number: 7, size: 1 << 40, label: "edit".into() },
        Message::Data(Kind::File, vec![1; CHUNK]),
        Message::Result(Kind::App, 9, None),
        Message::Result(Kind::File, 1 << 30, Some("disk is full".into())),
        Message::Cancel(Kind::Clipboard),
        Message::Forget,
        Message::Have { kind: Kind::Folder, number: 3, got: 1 << 33, sum: [9; 32] },
    ];
    for m in all {
        assert_eq!(Message::decode(&m.encode()), Some(m));
    }
    let long = [&[3, 1][..], &[0; CHUNK + 1]].concat();
    for bad in [&b""[..], &[0], &[1, 1], &[2, 1, 0], &[2, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], &[3], &[3, 1], &[4, 1, 0], &[6],
        &[4, 1, 0, 0, 0, 0, 65], &long, b"\x05\x01\0\0\0\0a\nb"] {
        assert_eq!(Message::decode(bad), None);
    }
    for bad in ["", ".", "..", "a/b", "/etc", "a\nb", &"x".repeat(101)] {
        assert_eq!(safe_name(bad), None);
    }
    assert_eq!(safe_name("My file.txt"), Some("My file.txt"));
}

#[test]
fn folders_come_out_as_they_were_and_stay_where_they_belong() {
    let files = [("a", None), ("a/empty", Some(vec![])), ("a/\u{928}", Some(vec![5; 3000])), ("z", Some(vec![1]))];
    let mut stream = Vec::new();
    for (path, data) in &files {
        stream.extend(folder::head(path, data.as_ref().map(|d| d.len() as u64)).unwrap());
        stream.extend(data.iter().flatten());
    }
    let unpack = |stream: &[u8], step: usize| -> Result<_, String> {
        let (mut u, mut got) = (folder::Unpacker::default(), Vec::<(String, Option<Vec<u8>>)>::new());
        for part in stream.chunks(step) {
            u.push(part, |p| {
                match p {
                    folder::Part::Folder(name) => got.push((name.into(), None)),
                    folder::Part::File(name) => got.push((name.into(), Some(Vec::new()))),
                    folder::Part::Data(d) => got.last_mut().unwrap().1.as_mut().unwrap().extend_from_slice(d),
                }
                Ok(())
            })?;
        }
        if u.is_complete() { Ok(got) } else { Err("not complete".into()) }
    };
    for step in [1, 7, 11, 4096] {
        let got = unpack(&stream, step).unwrap();
        assert!(got.iter().map(|g| (&*g.0, g.1.clone())).eq(files.iter().cloned()));
    }
    assert!(unpack(&stream[..stream.len() - 1], 100).is_err());
    assert!(unpack(&[&stream[..], &[0]].concat(), 100).is_err());
    for bad in ["", "..", "a/../../b", "/etc", "a//b", "a/", "a\nb", &"x/".repeat(40), &"x".repeat(1001)] {
        assert_eq!(folder::head(bad, None), None);
        let mut head = vec![0, bad.len() as u8, (bad.len() >> 8) as u8];
        head.extend([0; 8]);
        head.extend(bad.bytes());
        assert!(unpack(&head, 5).is_err(), "{bad}");
    }
    // Nonsense ends as well.
    for i in 0..stream.len().min(40) {
        for bit in 0..8 {
            let mut bad = stream.clone();
            bad[i] ^= 1 << bit;
            let _ = unpack(&bad, 9);
        }
    }
}

#[test]
fn codes_have_six_digits() {
    let codes: Vec<_> = (0..50).map(|_| new_code(source).unwrap()).collect();
    assert!(codes.iter().all(|c| c.len() == CODE_DIGITS && c.bytes().all(|b| b.is_ascii_digit())));
    assert!(codes.iter().any(|c| *c != codes[0]));
    assert_eq!(new_code(|_| Err(())), Err(LinkError::NoRandom));
}
