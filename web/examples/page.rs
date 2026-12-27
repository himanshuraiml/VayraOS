//! Lays out a page from a file, to try the engine without the system:
//! `cargo run --release -p vayra_web --example page -- FILE [WIDTH [STYLE SHEET...]]`

use std::collections::BTreeMap;
use std::time::Instant;
use vayra_web::{css::Sheet, decode, layout, layout::plain, style::Styles, Document, Font, Measure};

struct Even;

impl Measure for Even {
    fn width(&self, text: &str, font: Font) -> i32 {
        text.chars().count() as i32 * font.size as i32 / 2
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let bytes = std::fs::read(args.next().expect("which file?")).unwrap();
    let width = args.next().map_or(1000, |w| w.parse().unwrap());
    let start = Instant::now();
    let doc = Document::parse(&decode(&bytes, ""));
    let parsed = start.elapsed();
    let mut sheet = Sheet::default();
    for n in (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "style") {
        sheet.add(&doc.text(n), width);
    }
    args.for_each(|f| sheet.add(&decode(&std::fs::read(f).unwrap(), ""), width));
    let read = start.elapsed();
    let styles = Styles::new(&doc, &sheet, width, 700);
    let styled = start.elapsed();
    let page = layout(&doc, &styles, &BTreeMap::new(), &Even, width);
    println!("{}", plain(&page));
    eprintln!(
        "{} nodes, {} items, {}x{}; parsed {parsed:?}, sheets {:?}, styles {:?}, layout {:?}",
        doc.nodes.len(), page.items.len(), page.width, page.height, read - parsed, styled - read, start.elapsed() - styled
    );
}
