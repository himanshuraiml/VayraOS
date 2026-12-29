use alloc::format;

use super::*;

pub struct File(pub Vec<u8>);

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

pub fn open(data: &[u8]) -> Result<Sound<File>, String> {
    Sound::open(File(data.to_vec()))
}

fn file_of(sound: &mut Sound<File>) -> &mut Whole<File> {
    let Inner::File(whole) = &mut sound.0 else { panic!("it is a stream") };
    whole
}

pub fn rest(sound: &mut Sound<File>) -> Vec<Pair> {
    let mut out = Vec::new();
    // Every call uses up some of the file or ends.
    for _ in 0..file_of(sound).source.size() + 100 {
        if !sound.read(&mut out).unwrap() {
            return out;
        }
    }
    panic!("does not end");
}

/// How loud one frequency is in one channel, 1.0 being the loudest possible.
pub fn tone(sound: &[Pair], channel: usize, frequency: f32) -> f32 {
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

const FLAC: [(&str, &[u8]); 3] =
    [("stereo", include_bytes!("samples/stereo.flac")), ("deep", include_bytes!("samples/deep.flac")), ("noise", include_bytes!("samples/noise.flac"))];

/// Number of pairs, and a sum of all bytes.
const STEREO: (usize, u64) = (24000, 0x2f9f30f3917ce7e5);
const DEEP: (usize, u64) = (14400, 0x3a6de4b625c565d5);
const NOISE: (usize, u64) = (48000, 0x19e8ab755b13879d);

#[test]
fn flac_files_give_exactly_what_was_packed() {
    for (name, data) in FLAC {
        let all = rest(&mut open(data).unwrap());
        // What ffmpeg says is in them, as 16 bits.
        let sum = all.iter().flatten().flat_map(|s| s.to_le_bytes()).fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
        let wanted = match name {
            "stereo" => STEREO,
            "deep" => DEEP,
            _ => NOISE,
        };
        assert_eq!((all.len(), sum), wanted, "{name}");
    }
}

#[test]
fn flac_files_go_on_anywhere() {
    let whole = rest(&mut open(FLAC[2].1).unwrap());
    for to in [0, 5_000, 40_000, 47_000, 48_000] {
        let mut s = open(FLAC[2].1).unwrap();
        s.seek(to);
        let at = s.position() as usize;
        assert!(at <= to as usize && to as usize - at < 40_000, "{to}: {at}");
        assert_eq!(rest(&mut s), &whole[at..], "{to}");
    }
}

#[test]
fn what_files_say_about_themselves() {
    let of = |data: &[u8]| tags(&mut File(data.to_vec()));
    let t = of(FLAC[0].1);
    assert_eq!((&*t.title, &*t.artist, &*t.album), ("Ein Stück", "Somebody", "हिन्दी"));
    assert!(t.picture.starts_with(b"\x89PNG"));
    let t = of(include_bytes!("samples/tagged.mp3"));
    assert_eq!((&*t.title, &*t.artist, &*t.album), ("Ein Stück", "Somebody", "हिन्दी"));
    assert!(t.picture.starts_with(b"\x89PNG"));
    // The oldest kinds.
    let mut old = Vec::from(*b"TAG");
    old.resize(128, 0);
    old[3..7].copy_from_slice(b"Song");
    old[33..36].copy_from_slice(b"Two");
    let t = of(&[&[0; 200][..], &old].concat());
    assert_eq!((&*t.title, &*t.artist), ("Song", "Two"));
    assert_eq!(of(b"ID3\x02\0\0\0\0\0\x0dTT2\0\0\x05\0Song").title, "Song");
    assert_eq!(of(b""), Tags::default());
}

#[test]
fn damaged_flac_files_and_tags() {
    let mut seed = 7u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for round in 0..300 {
        for file in [FLAC[0].1, FLAC[1].1, include_bytes!("samples/tagged.mp3")] {
            let mut data = file.to_vec();
            // Mostly at the start, where sizes stand.
            for _ in 0..1 + random() % 5 {
                let at = random() % if round % 2 == 0 { 400 } else { data.len() };
                data[at] = random() as u8;
            }
            if round % 5 == 0 {
                data.truncate(random() % data.len());
            }
            tags(&mut File(data.clone()));
            if let Ok(mut s) = open(&data) {
                s.seek(random() as u64 % 100_000);
                rest(&mut s);
            }
        }
    }
}

const TONE: &[u8] = include_bytes!("samples/tone.ogg");
const CLICKS: &[u8] = include_bytes!("samples/clicks.ogg");
const SIX: &[u8] = include_bytes!("samples/six.ogg");

/// Without changing the rate.
fn raw(data: &[u8]) -> Vec<Pair> {
    let mut s = open(data).unwrap();
    let s = file_of(&mut s);
    let Decoder::Vorbis(d) = &mut s.decoder else { panic!("not Vorbis") };
    let mut out = Vec::new();
    while d.read(&mut s.source, &mut out).unwrap() {}
    out
}

#[test]
fn ogg_files_sound_as_with_other_programs() {
    // Made with ffmpeg. Short and long blocks follow each other in it.
    let other = include_bytes!("samples/clicks.pcm").chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
    let own = raw(CLICKS);
    assert_eq!(own.len(), other.len());
    let most = own.iter().zip(other).map(|(a, b)| (a[0] as i32 - b as i32).abs()).max().unwrap();
    assert!(most <= 2, "{most}");
    assert!(own.iter().any(|p| p[0].abs() > 3000));

    let mut s = open(TONE).unwrap();
    let all = rest(&mut s);
    assert!(all.len().abs_diff(3 * RATE as usize) <= 20, "{}", all.len());
    assert!(s.length().unwrap().abs_diff(all.len() as u64) <= 20);
    let part = &all[RATE as usize / 2..RATE as usize * 5 / 2];
    assert!(close(tone(part, 0, 440.0), 0.5) && close(tone(part, 1, 660.0), 0.5));
    assert!(tone(part, 0, 660.0) < 0.01 && tone(part, 1, 440.0) < 0.01);

    // Left, middle, right, and three that are not used.
    let six = rest(&mut open(SIX).unwrap());
    let level = |c, f| tone(&six, c, f);
    assert!(level(0, 300.0) > 0.05 && level(0, 500.0) < 0.005 && level(1, 500.0) > 0.05 && level(1, 300.0) < 0.005);
    assert!(close(level(0, 400.0), level(0, 300.0) * 0.7) && level(0, 700.0) < 0.005);
}

const M4A: &[u8] = include_bytes!("samples/tone.m4a");
const RICH: &[u8] = include_bytes!("samples/rich.m4a");
const ADTS: &[u8] = include_bytes!("samples/tone.aac");
const SIX_M4A: &[u8] = include_bytes!("samples/six.m4a");

#[test]
fn aac_files_sound_as_with_other_programs() {
    // The first channel, made with ffmpeg. Sudden sounds, noise and tones are in it.
    let other: Vec<i16> = include_bytes!("samples/rich.pcm").chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    let own = rest(&mut open(RICH).unwrap());
    assert!(own.len() >= 24_000 && own.len() <= other.len(), "{} {}", own.len(), other.len());
    let most = own.iter().zip(&other).map(|(a, b)| (a[0] as i32 - *b as i32).abs()).max().unwrap();
    assert!(most <= 2, "{most}");
    assert!(own.iter().any(|p| p[0].abs() > 3000));

    for (data, exact) in [(M4A, true), (ADTS, false)] {
        let mut s = open(data).unwrap();
        let all = rest(&mut s);
        assert!(all.len().abs_diff(3 * RATE as usize) <= if exact { 20 } else { 3000 }, "{}", all.len());
        assert!(s.length().unwrap().abs_diff(all.len() as u64) <= if exact { 20 } else { 3000 });
        let part = &all[RATE as usize / 2..RATE as usize * 5 / 2];
        assert!(close(tone(part, 0, 440.0), 0.5) && close(tone(part, 1, 660.0), 0.5));
        assert!(tone(part, 0, 660.0) < 0.01 && tone(part, 1, 440.0) < 0.01);
    }
    let six = rest(&mut open(SIX_M4A).unwrap());
    let level = |c, f| tone(&six, c, f);
    assert!(level(0, 300.0) > 0.05 && level(0, 500.0) < 0.005 && level(1, 500.0) > 0.05 && level(1, 300.0) < 0.005);
    assert!(close(level(0, 400.0), level(0, 300.0) * 0.7) && level(0, 700.0) < 0.005);

    let tags = tags(&mut File(M4A.to_vec()));
    assert_eq!((&*tags.title, &*tags.artist, &*tags.album), ("Ein St\u{FC}ck", "Somebody", "हिन्दी"));
    assert!(tags.picture.starts_with(b"\x89PNG"));
    let alac = open(include_bytes!("samples/alac.m4a")).err().unwrap();
    assert!(alac.contains("alac, only AAC"), "{alac}");
}

#[test]
fn aac_files_go_on_anywhere() {
    let whole = rest(&mut open(M4A).unwrap());
    for to in [0, 20_000, 70_000, 143_000, 10_000_000] {
        let mut s = open(M4A).unwrap();
        s.seek(to);
        let at = s.position() as usize;
        let part = rest(&mut s);
        assert!(at.abs_diff((to as usize).min(whole.len())) <= 2, "{to}: {at}");
        assert!(part.len().abs_diff(whole.len() - at) <= 2, "{to}: {}", part.len());
    }
    // Without a table, the place is only about right.
    let mut s = open(ADTS).unwrap();
    s.seek(96_000);
    assert!(rest(&mut s).len().abs_diff(51_000) < 6000);
}

/// Damage at any place: reading ends, and never needs a lot of memory.
#[test]
fn places_behind_the_end_of_a_file() {
    let mut bad = M4A.to_vec();
    let find = |data: &[u8], name: &[u8]| data.windows(4).rposition(|w| w == name).unwrap();
    // Each of these gets four bytes longer.
    for name in [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"] {
        let at = find(&bad, name);
        let size = u32::from_be_bytes(bad[at - 4..at].try_into().unwrap()) + 4;
        bad[at - 4..at].copy_from_slice(&size.to_be_bytes());
    }
    let at = find(&bad, b"stco");
    bad[at..at + 4].copy_from_slice(b"co64");
    bad.splice(at + 12..at + 16, [0xFF; 8]);
    for last in [0xF0, 0xFF] {
        bad[at + 19] = last;
        let mut s = open(&bad).unwrap();
        assert!(!matches!(s.read(&mut Vec::new()), Ok(true)));
    }
}

#[test]
fn damaged_aac_files() {
    let mut n = 7u64;
    let mut random = |most: usize| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 33) as usize % most
    };
    for data in [M4A, RICH, ADTS, SIX_M4A] {
        // The tables of an M4A file are at its end.
        let tables = data.windows(4).rposition(|w| w == b"moov").unwrap_or(0);
        for round in 0..200 {
            let mut bad = data.to_vec();
            for _ in 0..1 + round % 20 {
                let at = if round % 2 == 0 { tables + random(data.len() - tables) } else { random(data.len()) };
                bad[at] = random(256) as u8;
            }
            if round % 10 == 0 {
                bad.truncate(random(data.len()));
            }
            tags(&mut File(bad.clone()));
            if let Ok(mut s) = open(&bad) {
                s.seek(s.length().unwrap_or(0) / 2);
                let mut out = Vec::new();
                for _ in 0..400 {
                    out.clear();
                    if !s.read(&mut out).unwrap_or(false) {
                        break;
                    }
                }
            }
        }
    }
}

#[test]
fn ogg_files_go_on_anywhere() {
    let whole = rest(&mut open(TONE).unwrap());
    for to in [0, 20_000, 70_000, 143_000, 10_000_000] {
        let mut s = open(TONE).unwrap();
        s.seek(to);
        let at = s.position();
        assert!(at <= to && to.min(144_000) - at < 48_000 * 2, "{to}: {at}");
        let left = rest(&mut s).len() as u64;
        assert!(left.abs_diff(whole.len() as u64 - at) < 5000, "{to}: {at} {left}");
    }
}

#[test]
fn what_ogg_files_say_and_others_in_them() {
    let of = |data: &[u8]| tags(&mut File(data.to_vec()));
    let t = of(TONE);
    assert_eq!((&*t.title, &*t.artist, &*t.album), ("Ein Stück", "Somebody", "हिन्दी"));
    let opus = include_bytes!("samples/opus.ogg");
    assert!(open(opus).err().unwrap().contains("Opus"));
}

#[test]
fn damaged_ogg_files() {
    let mut seed = 9u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for round in 0..600 {
        let mut data = [TONE, CLICKS, SIX][round % 3].to_vec();
        for _ in 0..1 + random() % 5 {
            let at = random() % if round % 2 == 0 { 4500 } else { data.len() };
            data[at] = random() as u8;
        }
        if round % 5 == 0 {
            data.truncate(random() % data.len());
        }
        if round % 4 != 0 {
            crate::ogg::repair(&mut data); // Or pages with changes would be left out.
        }
        tags(&mut File(data.clone()));
        if let Ok(mut s) = open(&data) {
            rest(&mut s);
            s.seek(random() as u64 % 200_000);
            rest(&mut s);
        }
    }
}

pub const FILM_WEBM: &[u8] = include_bytes!("samples/film.webm");
pub const FILM_MP4: &[u8] = include_bytes!("samples/film.mp4");
/// Does not say how long it or its parts are, as if it was still being recorded.
pub const LIVE: &[u8] = include_bytes!("samples/live.webm");

fn packets(movie: &mut Movie, file: &mut File) -> Vec<Packet> {
    core::iter::from_fn(|| movie.next(file).unwrap()).take(1000).collect()
}

#[test]
fn films_give_their_pictures() {
    // Time, size and place of some as ffprobe says them; those in `LIVE` have other places there.
    let films = [
        (FILM_WEBM, Codec::Vp9, Some(3003), [(3, 895, true), (503, 119, false), (1003, 909, true), (2503, 154, false)]),
        (FILM_MP4, Codec::Av1, Some(3000), [(0, 319, true), (500, 36, false), (1000, 321, true), (2500, 36, false)]),
        (LIVE, Codec::Vp8, None, [(0, 914, true), (500, 160, false), (1000, 914, true), (2500, 182, false)]),
    ];
    for (data, codec, length, some) in films {
        let mut file = File(data.to_vec());
        let mut movie = Movie::open(&mut file).unwrap().unwrap();
        assert_eq!((movie.codec, movie.size, movie.length), (codec, (64, 36), length));
        let all = packets(&mut movie, &mut file);
        assert_eq!(all.len(), 30);
        for (i, (time, len, is_key)) in [0, 5, 10, 25].into_iter().zip(some) {
            assert_eq!((all[i].time, all[i].len, all[i].is_key), (time, len, is_key));
        }
        for (to, first) in [(0, 0), (2, 0), (999, 0), (1003, 10), (1700, 10), (2100, 20), (9000, 20), (1200, 10)] {
            movie.seek(&mut file, to).unwrap();
            assert_eq!(packets(&mut movie, &mut file), all[first..], "{codec:?} from {to}");
        }
    }
    let place = |data: &[u8], i: usize| {
        let mut file = File(data.to_vec());
        packets(&mut Movie::open(&mut file).unwrap().unwrap(), &mut file)[i].at
    };
    assert_eq!([place(FILM_MP4, 0), place(FILM_MP4, 25)], [162, 11908]);
}

#[test]
fn the_first_pictures_come_with_what_describes_them() {
    let mut file = File(FILM_MP4.to_vec());
    let mut movie = Movie::open(&mut file).unwrap().unwrap();
    let all = packets(&mut movie, &mut file);
    let [first, second] = [0, 1].map(|i| movie.load(&mut file, &all[i]).unwrap());
    // A "sequence header", and then the packet itself.
    assert!(first[0] == 0x0A && first.len() > 319 && first.ends_with(&FILM_MP4[162..162 + 319]));
    assert_eq!(second.len(), all[1].len);
}

#[test]
fn h264_and_h265_are_made_ready_for_their_decoders() {
    let marks = |data: &[u8]| data.windows(4).filter(|w| *w == [0, 0, 0, 1]).count();
    for (data, sets) in [(&include_bytes!("samples/steps-h264.mp4")[..], 2), (include_bytes!("samples/steps-h264.mkv"), 2), (include_bytes!("samples/steps-h265.mp4"), 3)] {
        let mut file = File(data.to_vec());
        let mut movie = Movie::open(&mut file).unwrap().unwrap();
        let all = packets(&mut movie, &mut file);
        assert_eq!((all.len(), all[0].is_key, all[1].is_key), (50, true, false));
        // They are not in the order of their times, but none is missing.
        assert!(all.windows(2).any(|w| w[1].time < w[0].time));
        let mut times: Vec<u64> = all.iter().map(|p| p.time).collect();
        times.sort();
        assert!(times.iter().enumerate().all(|(i, t)| *t == i as u64 * 40), "{times:?}");
        let [first, second] = [0, 1].map(|i| movie.load(&mut file, &all[i]).unwrap());
        assert!(first.starts_with(&[0, 0, 0, 1]) && marks(&first) > sets && marks(&second) == 1, "{} {}", marks(&first), marks(&second));
        for (to, from) in [(0, 0), (799, 0), (800, 800), (1599, 800), (1999, 1600)] {
            movie.seek(&mut file, to).unwrap();
            let next = movie.next(&mut file).unwrap().unwrap();
            assert_eq!((next.time, next.is_key), (from, true));
        }
    }
}

#[test]
fn damaged_descriptions_and_packets_of_units() {
    use crate::units::Setup;
    let set = [1, 100, 0, 30, 0xFF, 0xE1, 0, 2, 0x67, 9, 1, 0, 1, 0x68];
    let setup = Setup::of(Codec::H264, &set).unwrap();
    assert_eq!(setup.config, [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68]);
    assert_eq!(setup.packet(&[0, 0, 0, 1, 5, 0, 0, 0, 0, 0, 0, 0, 200, 6, 7], false), [0, 0, 0, 1, 5, 0, 0, 0, 1, 6, 7]);
    assert!((0..set.len()).all(|len| Setup::of(Codec::H264, &set[..len]).is_none()));
    assert!((0..24).all(|len| Setup::of(Codec::H265, &[0xFF; 24][..len]).is_none()));
    // Lengths of two bytes.
    let setup = Setup::of(Codec::H264, &[1, 100, 0, 30, 0xFD, 0xE0, 0]).unwrap();
    assert_eq!(setup.packet(&[0, 1, 5, 0, 1, 6, 9], true), [0, 0, 0, 1, 5, 0, 0, 0, 1, 6]);
}

#[test]
fn other_films_are_refused_and_music_has_no_pictures() {
    let open = |data: &[u8]| Movie::open(&mut File(data.to_vec())).map(|m| m.is_some());
    assert!(open(include_bytes!("samples/old.mp4")).unwrap_err().contains("only AV1"));
    for data in [M4A, TONE, FLAC[0].1, SAMPLES[0].1] {
        assert_eq!(open(data), Ok(false));
    }
    assert!(super::tests::open(LIVE).err().unwrap().contains("Opus"));
}

#[test]
fn the_sound_of_films_is_that_of_the_file_it_came_from() {
    let whole = rest(&mut open(FILM_WEBM).unwrap());
    let own = rest(&mut open(TONE).unwrap());
    let same = whole.iter().zip(&own).filter(|(a, b)| a == b).count();
    assert!(same + 1000 > own.len(), "{same} of {}", own.len());
    assert!((0.4..0.6).contains(&tone(&rest(&mut open(FILM_MP4).unwrap()), 0, 440.0)));
    for to in [0, 30_000, 100_000] {
        let mut s = open(FILM_WEBM).unwrap();
        s.seek(to);
        assert!(s.position().abs_diff(to) < 3000, "{to}: {}", s.position());
        let from = s.position() as usize;
        let after = rest(&mut s);
        // The times are only as exact as a millisecond.
        let fits = (0..200).any(|shift| (0..3000).all(|i| after[2000 + i][0].abs_diff(own[(from + 1900 + shift + i).min(own.len() - 1)][0]) < 700));
        assert!(fits, "{to}");
    }
}

#[test]
fn damaged_films() {
    let mut n = 11u64;
    let mut random = |most: usize| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 33) as usize % most
    };
    for data in [FILM_WEBM, FILM_MP4, LIVE] {
        // What describes them is at one end.
        for round in 0..1000 {
            let mut bad = data.to_vec();
            for _ in 0..1 + round % 20 {
                let at = match round % 3 {
                    0 => random(700),
                    1 => data.len() - 1 - random(2500),
                    _ => random(data.len()),
                };
                bad[at] = random(256) as u8;
            }
            if round % 10 == 0 {
                bad.truncate(random(data.len()));
            }
            let mut file = File(bad);
            let Ok(Some(mut movie)) = Movie::open(&mut file) else { continue };
            for to in [0, 1500, u64::MAX] {
                let _ = movie.seek(&mut file, to);
                for _ in 0..40 {
                    let Ok(Some(packet)) = movie.next(&mut file) else { break };
                    assert!(movie.load(&mut file, &packet).unwrap().len() <= data.len() + 100);
                }
            }
            if let Ok(mut s) = open(&file.0) {
                s.seek(s.length().unwrap_or(0) / 2);
                let _ = (0..200).take_while(|_| s.read(&mut Vec::new()).unwrap_or(false)).count();
            }
        }
    }
}
