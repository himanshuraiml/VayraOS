//! Writes a GIF, WebP or SVG picture as a PPM file on grey ground: `show FILE OUT [WIDTH]`.
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).unwrap();
    let wide = args.get(3).map_or(0, |w| w.parse().unwrap());
    let most = 50_000_000;
    let p = if vayra_picture::svg::is(&data) {
        vayra_picture::svg::decode(&data, (wide, 0), most).unwrap().0
    } else if vayra_picture::webp::is(&data) {
        vayra_picture::webp::decode(&data, most).unwrap()
    } else {
        let mut film = vayra_picture::gif::Gif::new(&data, most).unwrap();
        film.next();
        film.into_shown()
    };
    let mut out = std::fs::File::create(&args[2]).unwrap();
    write!(out, "P6 {} {} 255\n", p.w, p.h).unwrap();
    let on_grey = |p: &u32| {
        let [a, r, g, b] = p.to_be_bytes();
        [r, g, b].map(|c| ((c as u32 * a as u32 + 220 * (255 - a as u32)) / 255) as u8)
    };
    out.write_all(&p.pixels.iter().flat_map(on_grey).collect::<Vec<u8>>()).unwrap();
}
