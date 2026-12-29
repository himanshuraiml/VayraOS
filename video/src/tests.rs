use super::*;
use std::vec::Vec;

/// Codec and packets of a file in the simple IVF format.
fn ivf(file: &[u8]) -> (Codec, Vec<&[u8]>) {
    let codec = match &file[8..12] {
        b"AV01" => Codec::Av1,
        b"VP80" => Codec::Vp8,
        b"VP90" => Codec::Vp9,
        other => panic!("{other:?}"),
    };
    let (mut rest, mut packets) = (&file[32..], Vec::new());
    while let Some((head, after)) = rest.split_first_chunk::<12>() {
        let len = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
        packets.push(&after[..len]);
        rest = &after[len..];
    }
    (codec, packets)
}

const SAMPLES: [&[u8]; 4] = [
    include_bytes!("samples/four-av1.ivf"),
    include_bytes!("samples/four-av1-10.ivf"),
    include_bytes!("samples/four-vp8.ivf"),
    include_bytes!("samples/four-vp9.ivf"),
];

#[test]
fn colours_are_right_in_every_format() {
    for (i, sample) in SAMPLES.into_iter().enumerate() {
        let (codec, packets) = ivf(sample);
        let mut decoder = Decoder::new(codec).unwrap();
        let mut count = 0;
        for packet in packets {
            decoder.put(packet).unwrap();
            while let Some(picture) = decoder.next().unwrap() {
                count += 1;
                for shrink in [1, 2, 3] {
                    let mut pixels = Vec::new();
                    let (w, h) = picture.pixels(shrink, &mut pixels);
                    assert_eq!((w, h, pixels.len()), (160usize.div_ceil(shrink), 120usize.div_ceil(shrink), w * h));
                    for (x, y, right) in [(1, 1, 0xE02020), (3, 1, 0x20C040), (1, 3, 0x3030E0), (3, 3, 0xF0F0F0)] {
                        let is = pixels[y * h / 4 * w + x * w / 4];
                        let near = (0..3).all(|c| ((is >> (c * 8) & 255) as i32 - (right >> (c * 8) & 255) as i32).abs() <= 6);
                        assert!(near && is >> 24 == 0, "sample {i}, 1/{shrink}: {is:06x} for {right:06x}");
                    }
                }
            }
        }
        assert_eq!(count, 10, "sample {i}");
    }
}

#[test]
fn damaged_packets_do_no_harm() {
    let mut random = 1u64;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % below as u64) as usize
    };
    let rounds = std::env::var("VIDEO_ROUNDS").map_or(60, |n| n.parse().unwrap());
    for _ in 0..rounds {
        for sample in SAMPLES {
            let (codec, packets) = ivf(sample);
            let mut decoder = Decoder::new(codec).unwrap();
            let mut pixels = Vec::new();
            for packet in packets {
                let mut packet = packet.to_vec();
                for _ in 0..next(3) {
                    let at = next(packet.len());
                    packet[at] = next(256) as u8;
                }
                if next(20) == 0 {
                    packet.truncate(next(packet.len()));
                }
                let _ = decoder.put(&packet);
                while let Ok(Some(picture)) = decoder.next() {
                    pixels.clear();
                    picture.pixels(picture.shrink_for(200, 200), &mut pixels);
                }
            }
        }
    }
}

#[test]
fn empty_and_foreign_packets_are_refused() {
    for codec in [Codec::Av1, Codec::Vp8, Codec::Vp9] {
        let mut decoder = Decoder::new(codec).unwrap();
        for packet in [&[][..], &[0xFF; 100], b"no video at all"] {
            let _ = decoder.put(packet);
            assert!(!matches!(decoder.next(), Ok(Some(_))));
        }
    }
}

/// Decodes `VIDEO` and writes what the decoder gave to `VIDEO.yuv`, to be compared with other decoders.
#[test]
#[ignore]
fn all_of_a_file() {
    use std::io::Write;
    let name = std::env::var("VIDEO").unwrap();
    let file = std::fs::read(&name).unwrap();
    let (codec, packets) = ivf(&file);
    let mut out = std::io::BufWriter::new(std::fs::File::create(name.clone() + ".yuv").unwrap());
    for write in [true, false] {
        let (mut decoder, mut count, mut colours) = (Decoder::new(codec).unwrap(), 0, std::time::Duration::ZERO);
        let start = std::time::Instant::now();
        for packet in &packets {
            decoder.put(packet).unwrap();
            while let Some(picture) = decoder.next().unwrap() {
                count += 1;
                if write {
                    for plane in &picture.planes {
                        (0..plane.height).for_each(|y| out.write_all(plane.row(y)).unwrap());
                    }
                } else {
                    let start = std::time::Instant::now();
                    picture.pixels(1, &mut Vec::new());
                    colours += start.elapsed();
                }
            }
        }
        if !write {
            println!("{name}: {count} pictures, {:?} each, {:?} of it for colours", start.elapsed() / count, colours / count);
        }
    }
}

struct File(Vec<u8>);

impl vayra_media::Source for File {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        Ok(self.0.get(at as usize..).unwrap_or(&[]).to_vec())
    }
}

/// How many packets a film has, and how many pictures they give.
fn film(data: Vec<u8>) -> (usize, usize) {
    let mut file = File(data);
    let mut movie = vayra_media::Movie::open(&mut file).unwrap().unwrap();
    let codec = match movie.codec {
        vayra_media::Codec::Av1 => Codec::Av1,
        vayra_media::Codec::Vp8 => Codec::Vp8,
        vayra_media::Codec::Vp9 => Codec::Vp9,
    };
    let mut decoder = Decoder::new(codec).unwrap();
    let (mut packets, mut pictures) = (0, 0);
    while let Some(packet) = movie.next(&mut file).unwrap() {
        packets += 1;
        decoder.put(&movie.load(&mut file, &packet).unwrap()).unwrap();
        while decoder.next().unwrap().is_some() {
            pictures += 1;
        }
    }
    (packets, pictures)
}

#[test]
fn every_packet_of_a_film_gives_its_picture() {
    if let Ok(name) = std::env::var("FILM") {
        println!("{:?}", film(std::fs::read(name).unwrap()));
    }
    for (data, count) in [(&include_bytes!("../../media/src/samples/film.webm")[..], 30), (include_bytes!("../../media/src/samples/film.mp4"), 30), (include_bytes!("../../media/src/samples/live.webm"), 30), (include_bytes!("../../media/src/samples/colours.mp4"), 60)] {
        assert_eq!(film(data.to_vec()), (count, count));
    }
}
