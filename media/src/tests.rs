use alloc::format;

use super::*;

struct File(Vec<u8>);

impl Source for File {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        let at = (at as usize).min(self.0.len());
        Ok(self.0[at..self.0.len().min(at + 1000)].to_vec())
    }
}

/// Three seconds of 440 Hz on the left and 660 Hz on the right, half as loud as possible.
const SAMPLES: [(&str, &[u8]); 3] = [
    ("cbr", include_bytes!("samples/cbr.mp3")),
    ("vbr", include_bytes!("samples/vbr.mp3")),
    ("mono", include_bytes!("samples/mono.mp3")),
];

fn open(data: &[u8]) -> Result<Sound<File>, String> {
    Sound::open(File(data.to_vec()))
}

fn rest(sound: &mut Sound<File>) -> Vec<Pair> {
    let mut out = Vec::new();
    // Every call uses up some of the file or ends.
    for _ in 0..sound.source.size() + 100 {
        if !sound.read(&mut out).unwrap() {
            return out;
        }
    }
    panic!("does not end");
}

/// How loud one frequency is in one channel, 1.0 being the loudest possible.
fn tone(sound: &[Pair], channel: usize, frequency: f32) -> f32 {
    let (mut a, mut b) = (0.0, 0.0);
    for (i, pair) in sound.iter().enumerate() {
        let at = i as f64 * frequency as f64 / RATE as f64;
        let turn = ((at - libm::floor(at)) * core::f64::consts::TAU) as f32;
        a += pair[channel] as f32 * libm::cosf(turn);
        b += pair[channel] as f32 * libm::sinf(turn);
    }
    libm::sqrtf(a * a + b * b) * 2.0 / sound.len() as f32 / 32768.0
}

fn wav(rate: u32, channels: u16, kind: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    let step = channels * bits / 8;
    let mut w = Vec::from(*b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0");
    w.extend([kind, channels].iter().flat_map(|n| n.to_le_bytes()));
    w.extend([rate, rate * step as u32].iter().flat_map(|n| n.to_le_bytes()));
    w.extend([step, bits].iter().flat_map(|n| n.to_le_bytes()));
    w.extend(b"data");
    w.extend((data.len() as u32).to_le_bytes());
    w.extend(data);
    w
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.03
}

#[test]
fn mp3_files_sound_right_and_have_the_right_length() {
    for (name, data) in SAMPLES {
        let mut s = open(data).unwrap();
        let all = rest(&mut s);
        let exact = name != "mono"; // It says nothing about its length.
        let difference = all.len().abs_diff(3 * RATE as usize);
        assert!(difference <= if exact { 20 } else { 5000 }, "{name}: {}", all.len());
        let length = s.length().unwrap() as usize;
        assert!(length.abs_diff(all.len()) <= if exact { 20 } else { 8000 }, "{name}: {length}");
        let part = &all[RATE as usize / 2..RATE as usize * 5 / 2];
        if name == "mono" {
            assert!(close(tone(part, 0, 440.0), 0.25) && close(tone(part, 1, 660.0), 0.25), "{name}");
        } else {
            assert!(close(tone(part, 0, 440.0), 0.5) && close(tone(part, 1, 660.0), 0.5), "{name}");
            assert!(tone(part, 0, 660.0) < 0.01 && tone(part, 1, 440.0) < 0.01, "{name}");
        }
        assert!(tone(part, 0, 880.0) < 0.01, "{name}");
    }
}

#[test]
fn titles_and_other_things_before_the_sound() {
    let mut data = Vec::from(*b"ID3\x04\0\0\0\0\x7F\x7F");
    data.resize(10 + 0x3FFF, 0xFF);
    data.extend_from_slice(SAMPLES[1].1);
    let all = rest(&mut open(&data).unwrap());
    assert!(all.len().abs_diff(3 * RATE as usize) <= 20);
}

#[test]
fn seeking() {
    let tone_wav: Vec<u8> = (0..88_200u32).flat_map(|i| (i as u16).to_le_bytes()).collect();
    let files = SAMPLES.map(|s| s.1.to_vec()).into_iter().chain([wav(44_100, 1, 1, 16, &tone_wav)]);
    for data in files {
        let mut s = open(&data).unwrap();
        let length = s.length().unwrap();
        for to in [length / 2, length / 10, length * 9 / 10] {
            s.seek(to);
            assert!(s.position().abs_diff(to) < 10);
            let left = rest(&mut s).len() as u64;
            assert!(left.abs_diff(length - to) < RATE as u64 / 4, "{to} of {length}: {left}");
        }
        s.seek(u64::MAX);
        assert!(rest(&mut s).len() < RATE as usize / 4);
        s.seek(0);
        assert!(rest(&mut s).len() as u64 >= length * 9 / 10);
    }
}

#[test]
fn wav_files() {
    let exact = wav(48_000, 2, 1, 16, &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(rest(&mut open(&exact).unwrap()), [[0x201, 0x403], [0x605, 0x807]]);
    let first = |w: Vec<u8>| rest(&mut open(&w).unwrap())[0];
    assert_eq!(first(wav(48_000, 1, 1, 8, &[0, 128])), [-32768; 2]);
    assert_eq!(first(wav(48_000, 1, 1, 24, &[9, 1, 2])), [0x201; 2]);
    assert_eq!(first(wav(48_000, 3, 1, 32, &[9, 9, 1, 2, 9, 9, 3, 4, 9, 9, 5, 6])), [0x201, 0x403]);
    let floats: Vec<u8> = [1.0f32, -9.0].iter().flat_map(|f| f.to_le_bytes()).collect();
    assert_eq!(first(wav(48_000, 2, 3, 32, &floats)), [32767, -32768]);
    // Cut off: what is there is played.
    let cut = &exact[..exact.len() - 4];
    assert_eq!(rest(&mut open(cut).unwrap()), [[0x201, 0x403]]);
    for bad in [wav(48_000, 0, 1, 16, &[]), wav(0, 1, 1, 16, &[0; 2]), wav(48_000, 1, 1, 12, &[0; 2]), wav(48_000, 1, 7, 8, &[0])] {
        assert!(open(&bad).is_err());
    }
    assert!(open(&exact[..30]).is_err());
}

#[test]
fn other_rates_keep_the_tone() {
    for rate in [8_000u32, 22_050, 44_100, 96_000, 192_000] {
        let data: Vec<u8> = (0..rate)
            .flat_map(|i| ((libm::sin(i as f64 * 1000.0 / rate as f64 * core::f64::consts::TAU) * 16384.0) as i16).to_le_bytes())
            .collect();
        let all = rest(&mut open(&wav(rate, 1, 1, 16, &data)).unwrap());
        assert!(all.len().abs_diff(RATE as usize) < 20, "{rate}: {}", all.len());
        let part = &all[4800..43_200];
        assert!(close(tone(part, 0, 1000.0), 0.5), "{rate}: {}", tone(part, 0, 1000.0));
        // Whatever is not the tone is very quiet.
        let power = part.iter().map(|p| (p[0] as f32 / 32768.0).powi(2)).sum::<f32>() / part.len() as f32;
        assert!((power - 0.125).abs() < 0.002, "{rate}: {power}");
    }
}

/// A tone above what fits must vanish instead of coming back as another one.
#[test]
fn too_high_tones_disappear() {
    let data: Vec<u8> = (0..96_000)
        .flat_map(|i| ((libm::sin(i as f64 * 35_000.0 / 96_000.0 * core::f64::consts::TAU) * 16384.0) as i16).to_le_bytes())
        .collect();
    let all = rest(&mut open(&wav(96_000, 1, 1, 16, &data)).unwrap());
    let loudest = all[1000..40_000].iter().map(|p| p[0].unsigned_abs()).max().unwrap();
    assert!(loudest < 200, "{loudest}");
}

#[test]
fn damaged_files_do_no_harm() {
    let mut random = 1u64;
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random
    };
    let good = [SAMPLES[0].1.to_vec(), SAMPLES[1].1.to_vec(), wav(44_100, 2, 1, 16, &[7; 9000])];
    for round in 0..150 {
        let mut data = good[round % 3].clone();
        // Often near the start, where the descriptions are.
        for _ in 0..1 + next() % 40 {
            let most = if next() % 2 == 0 { 200 } else { data.len() };
            let at = next() as usize % most;
            data[at] = next() as u8;
        }
        data.truncate(1 + next() as usize % (data.len() * 2));
        let Ok(mut s) = open(&data) else { continue };
        rest(&mut s);
        if let Some(length) = s.length() {
            s.seek(next() % (length + 2));
            rest(&mut s);
        }
    }
    assert!(open(b"").is_err() && open(b"RIFF").is_err() && open(&[0; 40_000]).is_err());
    let mut noise: Vec<u8> = (0..300_000).map(|_| next() as u8).collect();
    let _ = open(&noise).map(|mut s| rest(&mut s));
    noise[..12].copy_from_slice(b"RIFF\0\0\0\0WAVE");
    assert!(open(&noise).is_err(), "{}", format!("{:?}", &noise[..12]));
}
