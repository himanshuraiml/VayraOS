extern crate std;

use std::vec::Vec;

use crate::{gif, svg, webp, Picture};

const MOST: usize = 100_000;

fn pixels(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect()
}

/// The largest difference of a color in any pixel.
fn far(a: &[u32], b: &[u32]) -> u32 {
    assert_eq!(a.len(), b.len());
    let one = |a: u32, b: u32| a.to_be_bytes().iter().zip(b.to_be_bytes()).map(|(a, b)| a.abs_diff(b) as u32).max().unwrap();
    a.iter().zip(b).map(|(a, b)| one(*a, *b)).max().unwrap()
}

const LOSSLESS: &[u8] = include_bytes!("samples/lossless.webp");
const LOSSY: &[u8] = include_bytes!("samples/lossy.webp");
const PLAIN: &[u8] = include_bytes!("samples/plain.webp");
const MOVING: &[u8] = include_bytes!("samples/moving.webp");
const FILM: &[u8] = include_bytes!("samples/film.gif");

/// The other files hold what the tools of the WebP project and ffmpeg make of these.
#[test]
fn webp_as_the_original_decoder() {
    let p = webp::decode(LOSSLESS, MOST).unwrap();
    assert_eq!((p.w, p.h), (37, 29));
    assert_eq!(p.pixels, pixels(include_bytes!("samples/lossless.rgba")));
    let p = webp::decode(LOSSY, MOST).unwrap();
    assert!(far(&p.pixels, &pixels(include_bytes!("samples/lossy.rgba"))) <= 1);
    let plain: Vec<u32> = include_bytes!("samples/plain.rgb").chunks_exact(3).map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])).collect();
    assert!(far(&webp::decode(PLAIN, MOST).unwrap().pixels, &plain) <= 1);
    // Of a moving one the first picture, at its place.
    let p = webp::decode(MOVING, MOST).unwrap();
    assert_eq!((p.w, p.h, p.pixels[0]), (41, 35, 0));
    let still = webp::decode(LOSSLESS, MOST).unwrap();
    let (a, b) = (p.pixels[(14 + 6) * 41 + 18 + 4], still.pixels[14 * 37 + 18]);
    assert_eq!(a, b);
}

#[test]
fn gif_films() {
    let wanted = include_bytes!("samples/film.rgba");
    let mut film = gif::Gif::new(FILM, MOST).unwrap();
    for _ in 0..2 {
        for frame in wanted.chunks_exact(24 * 18 * 4) {
            assert_eq!(film.next(), Some(200));
            assert_eq!(film.shown().pixels, pixels(frame));
        }
        assert_eq!(film.next(), None);
        film.again();
    }
    assert!(gif::Gif::new(FILM, 24 * 18 - 1).is_none());
}

/// Whatever a file contains, reading it ends without a panic.
#[test]
fn damaged_files() {
    let mut seed = 1u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let svg = DRAWING.as_bytes();
    for round in 0..3000 {
        for file in [LOSSLESS, LOSSY, PLAIN, MOVING, FILM, svg] {
            let mut data = file.to_vec();
            for _ in 0..1 + random() % 4 {
                let at = random() % data.len();
                data[at] = random() as u8;
            }
            if round % 4 == 0 {
                data.truncate(random() % data.len());
            }
            read(&data);
        }
    }
}

fn read(data: &[u8]) {
    let _ = webp::decode(data, MOST);
    if let Some(mut film) = gif::Gif::new(data, MOST) {
        for _ in 0..20 {
            film.next();
        }
    }
    if data.first() == Some(&b'<') {
        let _ = svg::decode(data, (0, 0), 2000);
    }
}

const DRAWING: &str = "<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 20'>
<style>.a{fill:#f00} #b{fill:blue;fill-opacity:.5}</style>
<defs><linearGradient id='g'><stop offset='0' stop-color='#000'/><stop offset='100%' stop-color='#fff'/></linearGradient>
<radialGradient id='r' href='#g' cx='.5'/><clipPath id='c'><rect x='30' width='5' height='20'/></clipPath>
<symbol id='s' viewBox='0 0 1 1'><path d='M0 0h1v1H0z'/></symbol></defs>
<rect class='a' width='10' height='10'/><g transform='translate(10 0)'><rect id='b' width='10' height='10'/></g>
<rect x='20' width='10' height='10' fill='url(#g)'/><circle cx='35' cy='5' r='50' clip-path='url(#c)' fill='lime'/>
<path d='M0 10 h10 v10 h-10z M2 12 h6 v6 h-6z' fill-rule='evenodd'/>
<path d='M10 15H20' stroke='#0f0' stroke-width='4' stroke-dasharray='3 1' stroke-linecap='butt'/>
<use href='#s' x='20' y='10' width='10' height='10' fill='#00f'/>
<path d='M35 11a4 4 0 1 1-.01 0zm3 9.5e0' fill='none' stroke='currentColor' stroke-linejoin='round'/></svg>";

fn drawn(text: &str) -> Picture {
    svg::decode(text.as_bytes(), (0, 0), MOST).unwrap().0
}

#[test]
fn drawings() {
    let p = drawn(DRAWING);
    assert_eq!((p.w, p.h), (40, 20));
    let at = |x: usize, y: usize| p.pixels[y * 40 + x];
    assert_eq!(at(5, 5), 0xFFFF_0000);
    assert_eq!(at(15, 5) & 0xFF_FFFF, 0xFF);
    assert!((at(15, 5) >> 24).abs_diff(128) < 3);
    let grey = |x| at(x, 5) & 255;
    assert!(grey(21) < 50 && grey(25).abs_diff(140) < 15 && grey(28) > 200, "{} {} {}", grey(21), grey(25), grey(28));
    // Only what the cut-out shows.
    assert_eq!((at(32, 5), at(37, 5)), (0xFF00_FF00, 0));
    // A hole, and a line in pieces.
    assert_eq!((at(0, 15), at(5, 15)), (0xFF00_0000, 0));
    assert_eq!((at(11, 15), at(13, 15), at(11, 12)), (0xFF00_FF00, 0, 0));
    assert_eq!(at(25, 15), 0xFF00_00FF);
    // A ring.
    assert_eq!((at(35, 15), at(20, 19)), (0, 0xFF00_00FF));
    assert!(at(39, 15) >> 24 > 60);
}

#[test]
fn sizes_of_drawings() {
    let of = |attrs: &str, wanted| {
        let (p, natural) = svg::decode(std::format!("<svg {attrs}><path d='M0 0h9'/></svg>").as_bytes(), wanted, MOST).unwrap();
        ((p.w, p.h), natural)
    };
    assert_eq!(of("width='20' height='10'", (0, 0)), ((20, 10), (20, 10)));
    assert_eq!(of("viewBox='0 0 20 10' width='10em'", (0, 0)), ((160, 80), (160, 80)));
    assert_eq!(of("viewBox='0 0 20 10'", (200, 0)), ((200, 100), (20, 10)));
    let large = of("viewBox='0 0 20 10'", (9000, 0)).0;
    assert!(large.0 * large.1 <= MOST && large.0 > 400);
    assert!(svg::is(DRAWING.as_bytes()) && svg::is(b"<!-- made by x --><svg/>"));
    assert!(!svg::is(b"<!DOCTYPE html><html><svg></svg>") && !svg::is(b"<p>text <svg>"));
}

/// What would take for ever or need too much.
#[test]
fn drawings_of_strangers() {
    let use_all = |n: usize| (0..10).map(|_| std::format!("<use href='#x{n}'/>")).collect::<std::string::String>();
    let bomb: std::string::String = (0..30).map(|i| std::format!("<g id='x{}'>{}</g>", i + 1, use_all(i))).collect();
    drawn(&std::format!("<svg width='100' height='100'><g id='x0'><rect width='99' height='99'/></g>{bomb}</svg>"));
    drawn("<svg id='a' width='100' height='100'><use href='#a'/><clipPath id='c'><use href='#c'/></clipPath><rect clip-path='url(#c)' width='9' height='9'/></svg>");
    drawn("<svg><path stroke='red' stroke-dasharray='0.01' d='M0 0L1e30 1e30 -1e30 5'/><rect width='1e30' height='1e30' rx='1e30'/></svg>");
    drawn("<svg viewBox='0 0 1e-30 1e-30' width='9' height='9'><circle r='1e-30' stroke-width='1e30' stroke='red'/><path d='M0 0A0 1e-9 0 01 5 5 1 1 0 00NaN'/></svg>");
    drawn("<svg><linearGradient id='g' href='#h'/><linearGradient id='h' href='#g'/><rect width='5' height='5' fill='url(#g)'/></svg>");
}

/// Drawings that are only made to take long end soon.
#[test]
fn drawings_that_waste_time() {
    let zigzag: std::string::String = (0..60_000).map(|i| std::format!("L{} {}", i % 90, 200 + i % 7)).collect();
    let uses = "<use href='#a'/>".repeat(20_000);
    let clipped = "<use href='#a' clip-path='url(#c)'/>".repeat(20_000);
    let parts = "M0 0h1".repeat(60_000);
    let start = std::time::Instant::now();
    for (what, inside) in [
        // Nothing of it is seen, but it is read each time.
        ("outside", std::format!("<path id='a' d='M0 200{zigzag}'/>{uses}")),
        ("strokes", std::format!("<path id='a' d='M0 0{zigzag}' stroke='red' stroke-width='3' stroke-linejoin='round'/>{uses}")),
        ("dashes", std::format!("<path id='a' d='{parts}' stroke='red' stroke-dasharray='0.0001 0.0001 9999' stroke-dashoffset='9000'/>{uses}")),
        ("clips", std::format!("<clipPath id='c'><path d='M0 0{zigzag}'/></clipPath><rect id='a' width='9' height='9'/>{clipped}")),
    ] {
        let begun = std::time::Instant::now();
        let text = std::format!("<svg width='90' height='90'>{inside}</svg>");
        assert!(svg::decode(text.as_bytes(), (0, 0), MOST).is_some());
        std::println!("{what}: {:?}", begun.elapsed());
    }
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
