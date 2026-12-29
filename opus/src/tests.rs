use std::cell::Cell;
use std::prelude::v1::*;

use vayra_media::{Opus, Sound, Source};

use super::*;

const TONE: &[u8] = include_bytes!("samples/tone.ogg");
/// One channel, coded as speech.
const VOICE: &[u8] = include_bytes!("samples/voice.ogg");
const SIX: &[u8] = include_bytes!("samples/six.webm");
const FILM: &[u8] = include_bytes!("../../media/src/samples/live.webm");

struct File(Vec<u8>);

impl Source for File {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        let rest = &self.0[self.0.len().min(at as usize)..];
        Ok(rest[..rest.len().min(1000)].to_vec())
    }
}

impl Opus for Decoder {
    fn read(&mut self, packet: &[u8], out: &mut Vec<Pair>) -> Result<(), String> {
        Decoder::read(self, packet, out);
        Ok(())
    }

    fn restart(&mut self) -> Result<(), String> {
        Decoder::restart(self);
        Ok(())
    }
}

fn open(data: &[u8]) -> Result<Sound<File>, String> {
    Sound::open_with(File(data.to_vec()), &|head| Ok(Box::new(Decoder::new(head).ok_or("not known")?)))
}

fn rest(sound: &mut Sound<File>) -> Vec<Pair> {
    let mut out = Vec::new();
    for _ in 0..100_000 {
        if !sound.read(&mut out).unwrap_or(false) {
            return out;
        }
    }
    panic!("does not end");
}

/// How loud one frequency is in one channel, 1.0 being the loudest possible.
fn tone(sound: &[Pair], channel: usize, frequency: f32) -> f32 {
    let turn = |i: usize| (i as f64 * frequency as f64 / vayra_media::RATE as f64 * std::f64::consts::TAU) as f32;
    let sum = |of: fn(f32) -> f32| sound.iter().enumerate().map(|(i, p)| p[channel] as f32 * of(turn(i))).sum::<f32>();
    sum(f32::cos).hypot(sum(f32::sin)) * 2.0 / sound.len() as f32 / 32768.0
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn files_sound_right_and_have_the_right_length() {
    let mut s = open(TONE).unwrap();
    let all = rest(&mut s);
    let rate = vayra_media::RATE as usize;
    assert!(all.len().abs_diff(2 * rate) <= 20 && s.length().unwrap().abs_diff(all.len() as u64) <= 20, "{}", all.len());
    let part = &all[rate / 2..rate * 3 / 2];
    assert!(close(tone(part, 0, 440.0), 0.3) && close(tone(part, 1, 660.0), 0.3));
    assert!(tone(part, 0, 660.0) < 0.01 && tone(part, 1, 440.0) < 0.01);

    let voice = rest(&mut open(VOICE).unwrap());
    assert!(voice.len().abs_diff(rate * 3 / 2) <= 20 && voice.iter().all(|p| p[0] == p[1]));
    let loudest = [130.0, 260.0, 520.0].map(|f| tone(&voice, 0, f));
    assert!(loudest.iter().all(|l| *l > 0.05) && tone(&voice, 0, 390.0) < 0.02, "{loudest:?}");
}

#[test]
fn six_channels_become_two() {
    // 300 Hz is on the left, 400 on the right and 500 in the middle.
    let six = rest(&mut open(SIX).unwrap());
    let level = |c, f| tone(&six, c, f);
    assert!(level(0, 300.0) > 0.05 && level(0, 400.0) < 0.01 && level(1, 400.0) > 0.05 && level(1, 300.0) < 0.01);
    assert!((0..2).all(|c| close(level(c, 500.0), level(0, 300.0) * 0.7)));
}

#[test]
fn going_to_any_place_sounds_as_without_it() {
    let whole = rest(&mut open(TONE).unwrap());
    for to in [0, 1, 5000, 30_000, 44_100, 80_000, 88_000] {
        let mut s = open(TONE).unwrap();
        s.seek(to);
        let at = s.position() as usize;
        assert!(at.abs_diff(to as usize) < 3000, "{to}: {at}");
        let after = rest(&mut s);
        assert!((at + after.len()).abs_diff(whole.len()) <= 30, "{to}: {at} {}", after.len());
        // It is the same sound at the same place, but for the rounding of the rate.
        let part = &after[..after.len().min(4000)];
        let near = |shift: i32| {
            let of = |i: usize| whole.get((at + i).wrapping_add_signed(shift as isize)).map_or(0, |p| p[0] as i64);
            part.iter().enumerate().map(|(i, p)| (p[0] as i64 - of(i)).abs()).sum::<i64>() / part.len().max(1) as i64
        };
        let best = (-30..=30).map(near).min().unwrap();
        assert!(best < 400, "{to}: {best}");
    }
    let mut film = open(FILM).unwrap();
    film.seek(20_000);
    assert!(!rest(&mut film).is_empty());
}

#[test]
fn wrong_heads_are_refused() {
    let head = |channels: u8, family: u8, more: &[u8]| {
        let mut h = b"OpusHead\x01".to_vec();
        h.extend([channels, 0, 0, 0, 0, 0, 0, 0, 0, family]);
        h.extend(more);
        h
    };
    assert!(Decoder::new(&head(2, 0, &[])).is_some() && Decoder::new(&head(3, 1, &[2, 1, 0, 2, 1])).is_some());
    for bad in [head(0, 0, &[]), head(3, 0, &[]), head(9, 1, &[9, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]), head(3, 1, &[2, 1, 0]), head(2, 1, &[1, 2, 0, 1]), head(2, 1, &[1, 1, 0, 9]), head(2, 2, &[1, 1, 0, 1])] {
        assert!(Decoder::new(&bad).is_none(), "{bad:?}");
    }
    let all = head(2, 0, &[]);
    assert!((0..all.len()).all(|len| Decoder::new(&all[..len]).is_none()));
}

#[test]
fn damaged_packets_and_files_end() {
    let seed = Cell::new(7u32);
    let random = || {
        seed.set(seed.get().wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
        (seed.get() >> 8) as usize
    };
    // Any bytes.
    let mut d = Decoder::new(b"OpusHead\x01\x02\0\0\0\0\0\0\0\0\0").unwrap();
    let mut out = Vec::new();
    for _ in 0..20_000 {
        let packet: Vec<u8> = (0..random() % 200).map(|_| random() as u8).collect();
        out.clear();
        d.read(&packet, &mut out);
        assert!(out.len() <= MAX_PAIRS);
    }
    for data in [TONE, VOICE, SIX, FILM] {
        for _ in 0..60 {
            let mut bad = data.to_vec();
            for _ in 0..1 + random() % 8 {
                let at = random() % bad.len();
                bad[at] = random() as u8;
            }
            bad.truncate(bad.len() - random() % 2 * (random() % bad.len()));
            if let Ok(mut s) = open(&bad) {
                rest(&mut s);
                s.seek(random() as u64 % 100_000);
                rest(&mut s);
            }
        }
    }
}
