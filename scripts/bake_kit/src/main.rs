//! Draws the pictures of `design/sutra-brand-kit` into `user/kit/kit.bin`:
//! `cd scripts/bake_kit && cargo run --release`
//!
//! The file: how many pictures there are (`u32`), for each its name (24 bytes), its place and
//! its length (`u32`), then the pictures:
//! - `icon/NAME`: `ICON` x `ICON` pixels, one byte for how much of each is drawn in the main
//!   color, one for the accent. So the same icon fits every theme.
//! - `logo/light`, `logo/dark`: `LOGO` x `LOGO` pixels as `0xAARRGGBB`.
//! - `mark/light`, `mark/dark`: the same without its tile.
//! - `cursor/light/NAME`, ...: 32 x 32 pixels as `0xAARRGGBB`; the kit says which point clicks.
//! - `wall/NAME`, `small/NAME`: wallpapers as JPEG files, for the screen and to choose from.
//! - `splash`: the boot splash as a JPEG file, without the progress in its bar.

use std::fs;
use std::path::{Path, PathBuf};

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

const ICON: u32 = 72;
const LOGO: u32 = 128;
const NAME: usize = 24;

fn draw(svg: &str, w: u32, h: u32, part: (f32, f32, f32)) -> Pixmap {
    let mut options = Options::default();
    // The same letters on every computer, and free ones.
    for font in ["LiberationSans-Regular.ttf", "LiberationSans-Bold.ttf"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../user/fonts").join(font);
        options.fontdb_mut().load_font_data(fs::read(path).expect("a font"));
    }
    options.font_family = "Liberation Sans".into();
    let tree = Tree::from_str(svg, &options).expect("a drawing");
    let mut pixels = Pixmap::new(w, h).unwrap();
    // `part`: the square of the drawing to show.
    let scale = w as f32 / part.2;
    let place = Transform::from_translate(-part.0, -part.1).post_scale(scale, scale);
    resvg::render(&tree, place, &mut pixels.as_mut());
    pixels
}

/// The same as `0xAARRGGBB`, little endian.
fn argb(pixels: &Pixmap) -> Vec<u8> {
    let color = |p: &resvg::tiny_skia::PremultipliedColorU8| {
        let c = p.demultiply();
        [c.blue(), c.green(), c.red(), c.alpha()]
    };
    pixels.pixels().iter().flat_map(color).collect()
}

fn jpeg(pixels: &Pixmap, quality: u8) -> Vec<u8> {
    let rgb: Vec<u8> = pixels.pixels().iter().flat_map(|p| [p.red(), p.green(), p.blue()]).collect();
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    let (w, h) = (pixels.width() as u16, pixels.height() as u16);
    encoder.encode(&rgb, w, h, jpeg_encoder::ColorType::Rgb).unwrap();
    out
}

fn drawings(folder: &Path) -> Vec<(String, String)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(folder).expect("the folder").map(|e| e.unwrap().path()).collect();
    paths.retain(|p| p.extension().is_some_and(|e| e == "svg"));
    paths.sort();
    let name = |p: &PathBuf| p.file_stem().unwrap().to_str().unwrap().to_string();
    paths.iter().map(|p| (name(p), fs::read_to_string(p).unwrap())).collect()
}

/// `from` must be there, else the kit has changed and this has to follow.
fn replace(svg: &str, from: &str, to: &str) -> String {
    assert_eq!(svg.matches(from).count(), 1, "{from}");
    svg.replace(from, to)
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let kit = root.join("design/sutra-brand-kit");
    let mut all: Vec<(String, Vec<u8>)> = Vec::new();

    // Those that the kit has, and those that apps need besides, in the same style.
    let mut icons = drawings(&kit.join("icons/dark"));
    icons.extend(drawings(&root.join("scripts/bake_kit/icons")));
    for (name, svg) in icons {
        let svg = svg.replace("#F1F5F9", "#FF0000").replace("#38BDF8", "#00FF00").replace("#22D3EE", "#00FF00");
        let pixels = draw(&svg, ICON, ICON, (0.0, 0.0, 24.0));
        all.push((format!("icon/{name}"), pixels.pixels().iter().flat_map(|p| [p.red(), p.green()]).collect()));
    }
    for (name, file) in [("light", "app-icon"), ("dark", "icon-dark")] {
        // Without the shadow around it: the places for icons have no room for that.
        let svg = fs::read_to_string(kit.join(file).with_extension("svg")).unwrap().replace(" filter=\"url(#badge-shadow)\"", "");
        all.push((format!("logo/{name}"), argb(&draw(&svg, LOGO, LOGO, (43.0, 43.0, 426.0)))));
    }
    for (name, file) in [("light", "app-icon"), ("dark", "icon-dark")] {
        // Only the rings, without the tile.
        let svg = fs::read_to_string(kit.join(file).with_extension("svg")).unwrap();
        let (before, after) = svg.split_once("<rect").unwrap();
        let after = &after[after.find("<g ").unwrap()..];
        all.push((format!("mark/{name}"), argb(&draw(&format!("{before}{after}"), LOGO, LOGO, (122.0, 122.0, 268.0)))));
    }
    for theme in ["light", "dark"] {
        for (name, svg) in drawings(&kit.join("cursors").join(theme)) {
            all.push((format!("cursor/{theme}/{name}"), argb(&draw(&svg, 32, 32, (0.0, 0.0, 32.0)))));
        }
    }
    let mut walls = drawings(&kit.join("wallpapers"));
    for (name, file) in [("sutra-light", "wallpaper-light.svg"), ("sutra-dark", "wallpaper-dark.svg")] {
        walls.push((name.into(), fs::read_to_string(kit.join(file)).unwrap()));
    }
    for (name, svg) in walls {
        all.push((format!("wall/{name}"), jpeg(&draw(&svg, 1280, 720, (0.0, 0.0, 1920.0)), 95)));
        all.push((format!("small/{name}"), jpeg(&draw(&svg, 192, 108, (0.0, 0.0, 1920.0)), 92)));
    }

    let splash = fs::read_to_string(kit.join("boot-splash.svg")).unwrap();
    // The system is called VayraOS; one word, as in `design/vayraos-logo.svg`.
    let splash = replace(&splash, ">Sutra<", ">Vayra<");
    let splash = replace(&splash, "dx=\"10\"", "dx=\"4\"");
    let (first, second) = splash.split_once("</tspan>").expect("two parts of the name");
    let splash = format!("{first}</tspan>{}", second.trim_start());
    let bar = splash.lines().find(|l| l.contains("url(#progress-grad)")).expect("the progress").to_string();
    let splash = replace(&splash, &bar, "");
    let family = splash.split("font-family=\"").nth(1).and_then(|s| s.split('"').next()).unwrap().to_string();
    let splash = splash.replace(&family, "Liberation Sans");
    all.push(("splash".into(), jpeg(&draw(&splash, 1280, 720, (0.0, 0.0, 1920.0)), 95)));

    let mut head = (all.len() as u32).to_le_bytes().to_vec();
    let mut body: Vec<u8> = Vec::new();
    let start = 4 + all.len() * (NAME + 8);
    for (name, data) in &all {
        assert!(name.len() <= NAME, "{name} is too long");
        let mut field = name.clone().into_bytes();
        field.resize(NAME, 0);
        head.extend(field);
        head.extend(((start + body.len()) as u32).to_le_bytes());
        head.extend((data.len() as u32).to_le_bytes());
        body.extend(data);
        println!("{name:<26} {:>7}", data.len());
    }
    head.extend(body);
    println!("{} pictures, {} KiB", all.len(), head.len() / 1024);
    fs::write(root.join("user/kit/kit.bin"), head).unwrap();
}
