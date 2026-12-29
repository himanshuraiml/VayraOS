//! Films in pieces.

use super::tests::{open, rest, tone, File, FILM_MP4, FILM_WEBM, LIVE};
use super::*;
use crate::pieces::{Found, Parser};
use crate::stream::{Feed, Placing, Ranges};

/// `FILM_MP4` with a fragment for each second.
const PIECES: &[u8] = include_bytes!("samples/pieces.mp4");

const PLAIN: Placing = Placing { offset: 0, from: 0, to: u64::MAX, in_sequence: false };

fn opus(_: &[u8]) -> Result<alloc::boxed::Box<dyn Opus>, String> {
    struct Silence;
    impl Opus for Silence {
        fn read(&mut self, _: &[u8], out: &mut Vec<Pair>) -> Result<(), String> {
            out.resize(out.len() + 960, [0; 2]);
            Ok(())
        }
        fn restart(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
    Ok(alloc::boxed::Box::new(Silence))
}

fn feed(data: &[u8]) -> Feed {
    let mut feed = Feed::new(data.starts_with(&[0x1A]));
    feed.append(data, &PLAIN).unwrap();
    feed
}

fn movie(feed: &Feed) -> Movie {
    let (about, frames) = feed.pictures().unwrap();
    Movie::of_stream(&about, frames).unwrap()
}

fn packets(movie: &mut Movie) -> Vec<Packet> {
    core::iter::from_fn(|| movie.next(&mut File(Vec::new())).unwrap()).take(1000).collect()
}

fn heard(feed: &Feed, from: u64) -> Vec<Pair> {
    let mut sound = Sound::<File>::of_stream(feed.sound().unwrap(), &opus);
    sound.seek(from);
    let mut out = Vec::new();
    while sound.read(&mut out).unwrap() && !sound.waits() {}
    out
}

/// In milliseconds.
fn ranges(feed: &Feed) -> Ranges {
    feed.ranges().into_iter().map(|r| (r.0 / 1000, r.1 / 1000)).collect()
}

#[test]
fn it_does_not_matter_where_pieces_are_cut() {
    for (data, is_webm) in [(PIECES, false), (FILM_WEBM, true), (LIVE, true)] {
        let cut = |len: usize| {
            let (mut parser, mut found) = (Parser::new(is_webm), Vec::new());
            data.chunks(len).for_each(|c| parser.add(c, &mut found).unwrap());
            found
        };
        let whole = cut(data.len());
        assert!(matches!(&whole[0], Found::Tracks(t) if t.len() == 2));
        assert!(whole.len() > 100);
        for len in [1, 7, 1000] {
            assert!(cut(len) == whole, "{len}");
        }
    }
}

#[test]
fn pictures_are_the_same_as_in_the_whole_file() {
    for (stream, file, slack) in [(PIECES, FILM_MP4, 24), (FILM_WEBM, FILM_WEBM, 0), (LIVE, LIVE, 0)] {
        let mut file = File(file.to_vec());
        let mut whole = Movie::open(&mut file).unwrap().unwrap();
        let mut own = movie(&feed(stream));
        assert_eq!((own.codec, own.size), (whole.codec, whole.size));
        let (a, b) = (packets(&mut own), core::iter::from_fn(|| whole.next(&mut file).unwrap()).collect::<Vec<_>>());
        assert_eq!((a.len(), b.len()), (30, 30));
        for (a, b) in a.iter().zip(&b) {
            assert!(a.time.abs_diff(b.time) <= slack && a.is_key == b.is_key);
            assert!(own.load(&mut file, a).unwrap() == whole.load(&mut file, b).unwrap());
        }
        own.seek(&mut file, 1700).unwrap();
        assert!(packets(&mut own) == a[10..]);
        // It goes on as soon as there is more.
        assert!(own.waits());
    }
}

#[test]
fn sound_is_the_same_as_in_the_whole_file() {
    for (stream, file) in [(PIECES, FILM_MP4), (FILM_WEBM, FILM_WEBM)] {
        let (a, b) = (heard(&feed(stream), 0), rest(&mut open(file).unwrap()));
        assert!(a.len().abs_diff(b.len()) < 4000, "{} {}", a.len(), b.len());
        assert!((tone(&a, 0, 440.0) - tone(&b, 0, 440.0)).abs() < 0.02);
        // After a jump it is as exact as the times: nothing moves.
        let after = heard(&feed(stream), 48_000);
        let shift = (0..200).find(|s| (0..3000).all(|i| after[5000 + i][0].abs_diff(a[53_000 + s - 100 + i][0]) < 900));
        assert!(shift.is_some());
    }
}

#[test]
fn what_is_missing_is_waited_for() {
    let mut own = Feed::new(true);
    let half = FILM_WEBM.len() / 2;
    own.append(&FILM_WEBM[..half], &PLAIN).unwrap();
    let mut film = movie(&own);
    let first = packets(&mut film);
    assert!((10..20).contains(&first.len()) && film.waits());
    let mut sound = Sound::<File>::of_stream(own.sound().unwrap(), &opus);
    let mut out = Vec::new();
    while !sound.waits() {
        assert!(sound.read(&mut out).unwrap());
    }
    let before = out.len();
    assert!((40_000..100_000).contains(&before) && sound.position() == before as u64);
    own.append(&FILM_WEBM[half..], &PLAIN).unwrap();
    own.end(true);
    assert_eq!(first.len() + packets(&mut film).len(), 30);
    assert!(!film.waits());
    while sound.read(&mut out).unwrap() {}
    assert!(out.len() > 140_000 && !sound.waits());
    assert!(heard(&own, 0)[..before] == out[..before]);
}

#[test]
fn pieces_are_put_elsewhere_and_replaced() {
    let mut own = feed(LIVE);
    assert_eq!((feed(FILM_WEBM).length(), own.length()), (Some(3003), None));
    assert_eq!(ranges(&own), [(0, 3000)]);
    // The same once more, five seconds later: with a gap.
    let later = Placing { offset: 5_000_000, ..PLAIN };
    own.restart();
    own.append(LIVE, &later).unwrap();
    assert_eq!(ranges(&own).len(), 2);
    assert_eq!(ranges(&own)[1].0, 5000);
    let mut film = movie(&own);
    assert_eq!(packets(&mut film).len(), 30);
    assert!(film.waits());
    film.seek(&mut File(Vec::new()), 5500).unwrap();
    assert_eq!(packets(&mut film)[0].time, 5000);
    let frames = own.pictures().unwrap().1;
    let ahead = |t: u64| frames.borrow().ahead(t * 1000, 1_000_000);
    assert!((ahead(1000), ahead(4000), ahead(6000)) == (Some(1_000_000), None, Some(1_000_000)));
    assert!(ahead(2500).is_some_and(|a| (400_000..=600_000).contains(&a)));
    // From 1.2 s on it is replaced: what depended on what is gone goes, too.
    own.restart();
    own.append(LIVE, &Placing { offset: 1_200_000, ..PLAIN }).unwrap();
    film.seek(&mut File(Vec::new()), 0).unwrap();
    let times: Vec<u64> = packets(&mut film).iter().map(|p| p.time).collect();
    assert_eq!(times[..14], [0, 100, 200, 300, 400, 500, 600, 700, 800, 900, 1000, 1100, 1200, 1300]);
    assert_eq!(times.last(), Some(&4100));
    // Taking something away takes all with it that cannot be shown without it.
    own.remove(2_300_000, 2_400_000);
    film.seek(&mut File(Vec::new()), 0).unwrap();
    assert_eq!(packets(&mut film).last().unwrap().time, 2200);
    film.seek(&mut File(Vec::new()), 3300).unwrap();
    assert_eq!(packets(&mut film)[0].time, 3200);
}

#[test]
fn a_part_can_be_cut_out_or_put_in_a_row() {
    let mut own = Feed::new(true);
    own.append(LIVE, &Placing { from: 500_000, to: 2_000_000, ..PLAIN }).unwrap();
    // One can start only with a complete picture.
    let mut film = movie(&own);
    film.seek(&mut File(Vec::new()), 1000).unwrap();
    assert_eq!(packets(&mut film).iter().map(|p| p.time).collect::<Vec<_>>(), (10..20).map(|t| t * 100).collect::<Vec<_>>());
    let mut own = Feed::new(true);
    let row = Placing { in_sequence: true, ..PLAIN };
    for _ in 0..3 {
        own.append(LIVE, &row).unwrap();
        own.restart();
    }
    let all = ranges(&own);
    assert!(all.len() == 1 && all[0].0 == 0 && (9000..9100).contains(&all[0].1), "{all:?}");
}

#[test]
fn what_was_played_makes_room() {
    let mut own = Feed::new(true);
    for i in 0..20 {
        own.append(LIVE, &Placing { offset: i * 3_000_000, ..PLAIN }).unwrap();
        own.restart();
    }
    let all = own.bytes();
    own.make_room(30_000_000, all);
    assert_eq!(own.bytes(), all);
    own.make_room(30_000_000, all * 9 / 10);
    assert!(own.bytes() <= all * 9 / 10 && own.ranges()[0].0 > 3_000_000);
    // What is near stays, however little room there is.
    own.make_room(30_000_000, 0);
    assert_eq!(own.ranges()[0].0 / 1_000_000, 20);
    assert_eq!(ranges(&own).last().unwrap().1, 60_000);
}

#[test]
fn other_quality_goes_on_where_the_last_one_ended() {
    let mut own = feed(LIVE);
    own.append(FILM_WEBM, &Placing { offset: 3_000_000, ..PLAIN }).unwrap();
    let mut film = movie(&own);
    let all = packets(&mut film);
    assert_eq!(all.len(), 60);
    assert_eq!((film.kind_of(&all[0]).0, film.kind_of(&all[59]).0), (Codec::Vp8, Codec::Vp9));
    // The sound changes from Opus to Vorbis.
    let sound = heard(&own, 0);
    assert!((285_000..291_000).contains(&sound.len()), "{}", sound.len());
    assert!(sound[..100_000].iter().all(|p| *p == [0; 2]) && tone(&sound[150_000..], 0, 440.0) > 0.4);
}

#[test]
fn pictures_in_another_order_than_their_times() {
    for data in [&include_bytes!("samples/steps-h264-pieces.mp4")[..], include_bytes!("samples/steps-h265-pieces.mp4")] {
        let mut own = feed(data);
        assert_eq!(ranges(&own), [(80, 2080)]);
        let mut film = movie(&own);
        let first = packets(&mut film);
        assert_eq!((first.len(), first[0].time), (50, 80));
        assert!(first.windows(2).any(|w| w[1].time < w[0].time) && film.waits());
        // The same once more, and shifted: what was there gives way.
        own.append(data, &PLAIN).unwrap();
        assert_eq!((ranges(&own), packets(&mut movie(&own)).len()), ([(80, 2080)].to_vec(), 50));
        own.append(data, &Placing { offset: 2_000_000, ..PLAIN }).unwrap();
        assert_eq!(ranges(&own), [(80, 4080)]);
        let mut film = movie(&own);
        let all = packets(&mut film);
        let mut times: Vec<u64> = all.iter().map(|p| p.time).collect();
        times.sort();
        times.dedup();
        assert_eq!((all.len(), times.len(), times[99]), (100, 100, 4040));
        // Each goes on where the one with which it can start is.
        film.seek(&mut File(Vec::new()), 1500).unwrap();
        let next = film.next(&mut File(Vec::new())).unwrap().unwrap();
        assert_eq!((next.time, next.is_key), (880, true));
        own.remove(880_000, 1_680_000);
        // What needs the ones that are gone goes as well.
        let left = ranges(&own);
        assert!(left.len() == 2 && left[0] == (80, 880) && left[1].0 >= 1680 && left[1].1 == 4080, "{left:?}");
    }
    // Here it is not said when they are decoded.
    let own = feed(include_bytes!("samples/steps-h264.mkv"));
    assert_eq!((ranges(&own), packets(&mut movie(&own)).len()), ([(0, 2000)].to_vec(), 50));
}

#[test]
fn other_films_are_refused_in_pieces() {
    let mut own = Feed::new(false);
    assert!(own.append(include_bytes!("samples/old.mp4"), &PLAIN).unwrap_err().contains("mp4v"));
    assert!(Feed::new(true).append(PIECES, &PLAIN).is_err());
    assert!(Feed::new(false).append(LIVE, &PLAIN).is_err());
}

#[test]
fn damaged_pieces() {
    let mut n = 5u64;
    let mut random = |most: usize| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 33) as usize % most
    };
    for round in 0..3000 {
        let data = [PIECES, FILM_WEBM, LIVE, include_bytes!("samples/steps-h264-pieces.mp4"), include_bytes!("samples/steps-h264.mkv")][round % 5];
        let mut bad = data.to_vec();
        for _ in 0..1 + round % 20 {
            let at = random(if round % 2 == 0 { 1500 } else { data.len() });
            bad[at] = random(256) as u8;
        }
        let mut own = Feed::new(matches!(round % 5, 1 | 2 | 4));
        let placing = Placing { offset: random(9_000_000) as i64 - 4_000_000, in_sequence: round % 7 == 0, ..PLAIN };
        for part in bad.chunks(1 + random(data.len())) {
            if own.append(part, &placing).is_err() {
                own.restart();
            }
        }
        own.remove(random(3_000_000) as u64, random(6_000_000) as u64);
        own.make_room(random(20_000_000) as u64, random(30_000));
        own.ranges();
        own.end(round % 2 == 0);
        if own.pictures().is_some() {
            let mut film = movie(&own);
            for to in [0, 1500, u64::MAX] {
                film.seek(&mut File(Vec::new()), to).unwrap();
                packets(&mut film);
            }
        }
        if let Some(frames) = own.sound() {
            let mut sound = Sound::<File>::of_stream(frames, &opus);
            for to in [0, 100_000, u64::MAX] {
                sound.seek(to);
                let _ = (0..500).take_while(|_| sound.read(&mut Vec::new()).unwrap_or(false)).count();
            }
        }
    }
}
