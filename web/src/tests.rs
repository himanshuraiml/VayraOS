extern crate std;
use super::*;
use crate::css::Sheet;
use crate::layout::{plain, Rect};
use crate::select::PageText;
use crate::style::Styles;
use alloc::collections::BTreeMap;
use alloc::string::ToString;
use std::{format, println, vec};

/// Every letter is half as wide as high.
struct Even;

impl Measure for Even {
    fn width(&self, text: &str, font: Font) -> i32 {
        text.chars().count() as i32 * font.size as i32 / 2
    }
}

fn page_with(html: &str, width: i32, images: &[(usize, (i32, i32))]) -> (Document, Page) {
    let doc = Document::parse(html);
    let mut sheet = Sheet::default();
    for n in (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "style") {
        sheet.add(&doc.text(n), width);
    }
    let styles = Styles::new(&doc, &sheet, width, 600);
    let page = layout(&doc, &styles, &images.iter().copied().collect::<BTreeMap<_, _>>(), &Even, width);
    (doc, page)
}

fn page(html: &str) -> Page {
    page_with(&format!("<style>body{{margin:0}}</style>{html}"), 400, &[]).1
}

/// Text with its place: x, y of the letters.
fn texts(p: &Page) -> Vec<(String, i32, i32)> {
    p.items.iter().filter_map(|i| if let Item::Text { x, y, text, .. } = i { Some((text.clone(), *x, *y)) } else { None }).collect()
}

fn at(p: &Page, what: &str) -> (i32, i32) {
    let all = texts(p);
    all.iter().find(|t| t.0.trim() == what).map(|t| (t.1, t.2)).unwrap_or_else(|| panic!("no {what:?} in {all:?}"))
}

fn fills(p: &Page) -> Vec<(Rect, u32)> {
    p.items.iter().filter_map(|i| if let Item::Fill { rect, color, .. } = i { Some((*rect, *color)) } else { None }).collect()
}

#[test]
fn the_tree() {
    let d = Document::parse("<!DOCTYPE html><p>One<p class=a id='b'>Two &amp; 3 &lt; 4<ul><li>x<li>y</ul><img src=a.png>z");
    let tags: Vec<&str> = d.nodes.iter().map(|n| n.tag.as_str()).collect();
    assert_eq!(tags, ["", "html", "body", "p", "", "p", "", "ul", "li", "", "li", "", "img", ""]);
    assert_eq!((d.nodes[3].parent, d.nodes[5].parent), (2, 2));
    assert_eq!(d.nodes[10].parent, 7);
    assert_eq!(d.text(5), "Two & 3 < 4");
    assert_eq!((d.attr(5, "class"), d.attr(5, "id")), (Some("a"), Some("b")));
    // Head and body are there even if nobody wrote them, and only once.
    let d = Document::parse("<title>t</title> <meta a=b>x<body class=c>y</body>z<html lang=en><body>");
    let tags: Vec<&str> = d.nodes.iter().map(|n| n.tag.as_str()).collect();
    assert_eq!(tags, ["", "html", "title", "", "meta", "body", ""]);
    assert_eq!((d.attr(5, "class"), d.attr(1, "lang"), d.text(5).as_str()), (Some("c"), Some("en"), "xyz"));
}

#[test]
fn characters() {
    assert_eq!(html::unescape("&eacute;&#233;&#xE9;&copy &nope; &#150; a&b ?a=1&copy=2 &"), "ééé© &nope; – a&b ?a=1&copy=2 &");
    assert_eq!(html::unescape("&#0;&#x110000;&#99999999999;"), "\u{FFFD}\u{FFFD}\u{FFFD}");
    assert_eq!(decode(b"caf\xe9 \x93x\x94", "text/html; charset=ISO-8859-1"), "café “x”");
    assert_eq!(decode("café".as_bytes(), "text/html; charset=iso-8859-1"), "café");
    assert_eq!(decode(b"<meta charset=windows-1252>\xe9", ""), "<meta charset=windows-1252>é");
}

#[test]
fn depth_has_a_limit() {
    let d = Document::parse(&"<div>".repeat(1000));
    let depth = |n: usize| core::iter::successors(Some(n), |n| (*n != 0).then(|| d.nodes[*n].parent)).count() - 1;
    assert!((0..d.nodes.len()).all(|n| depth(n) <= 100));
}

#[test]
fn scripts_and_comments_are_not_text() {
    let d = Document::parse("a<script>if (1<2) '</p>'</script>b<!-- <b>no</b> -->c<style>p{}</style><title>A &amp; B\n C</title>");
    assert_eq!(d.title(), "A & B C");
    let p = page("a<script>if (1<2) '</p>'</script>b<!-- <b>no</b> -->c<noscript> shown</noscript>");
    assert_eq!(plain(&p), "abc shown");
}

#[test]
fn broken_pages_give_something() {
    for html in ["", "<", "<>", "</", "<a", "<a b", "<a b=", "<a b='", "<!--", "<!", "&", "&#", "&#x;", "<table><td><table><tr><p></table>",
        "</p></div></br>", "<p style='width:calc(1px'>x", "<style>@media{a{b", "<style>a[b{}</style><a>", "<li>x", "<td>x", "<select><option>",
        "<svg><path/></svg>x", "<table></table>", "<table><caption>c</table>", "<p style='margin:-99999999999px;font-size:1e30px'>x",
        "<td rowspan=99999999 colspan=999999999>x", "<ol start=2147483647><li>a<li>b", "<p style='width:var(--a);--a:var(--a)'>é"] {
        page(html);
    }
    // Cut at every place, also inside of characters' names and tags.
    let whole = "<style>a>b:first-child,.c{color:#123;margin:1em}</style><table border=1><tr><td colspan=2>é &amp; <a href='x'>y</a></table><div style='display:flex'><p>1<p>2</div>";
    for i in 0..whole.len() {
        if whole.is_char_boundary(i) {
            page(&whole[..i]);
        }
    }
}

#[test]
fn hostile_pages_end_soon() {
    let start = std::time::Instant::now();
    let many = |s: &str, n: usize| s.repeat(n);
    let cases = [
        ("deep", many("<div>", 100_000)),
        ("deep tables", many("<table><tr><td>", 20_000)),
        ("deep flex", many("<div style='display:flex'>x", 3_000)),
        ("deep blocks in lines", many("<div style='display:inline-block'>x", 3_000)),
        ("floats", many("<div style='float:left;width:30px'>x</div>", 20_000)),
        ("list", format!("<ol>{}", many("<li>x", 50_000))),
        ("wide table", format!("<table><tr>{}", many("<td>x", 50_000))),
        ("long table", format!("<table>{}", many("<tr><td rowspan=1000>x<td>y", 20_000))),
        ("long word", many("x", 1_000_000)),
        ("words", many("x ", 1_000_000)),
        ("siblings", format!("<style>b~i~u{{color:red}}</style>{}", many("<b></b><u></u>", 20_000))),
        ("selectors", format!("<style>{}{{color:red}}</style>{}<p>", String::from("[z] ") + &many("div ", 18) + "p", many("<div>", 90))),
        ("variables of elements", format!("<style>{}</style>{}",
            (0..90).map(|i| format!(".a{i}{{--b:var(--a{i});--a{}:{}}}", i + 1, "x".repeat(1900))).collect::<String>(),
            (0..3000).map(|i| format!("<div class=a{}>x", i % 90)).collect::<String>())),
        ("variables", format!("<style>:root{{{}}}p{{color:var(--x29)}}</style><p>x",
            (0..30).map(|i| format!("--x{}:var(--x{i}) var(--x{i});", i + 1)).collect::<String>())),
        ("counting", format!("<style>u:nth-child(odd){{color:red}}</style>{}", many("<u></u>", 50_000))),
        ("rules", format!("<style>{}</style>{}", many("p{color:red}", 20_000), many("<p>x", 200))),
        ("fields", format!("<form>{}", many("<input name=a>", 30_000))),
        ("inline boxes", many("<b style='padding:1px;border:1px solid'>x", 3_000)),
        ("high", many("<p style='height:99999999px;margin:99999999px'>x", 50_000)),
        ("placed in each other", many("<div style='position:absolute;z-index:1;inset:0'>", 90) + &many("<p style='position:absolute;top:50%'>x</p>", 20_000)),
        ("many placed", many("<div style='position:fixed;overflow:hidden'><b style='position:sticky;top:0'>x</b></div>", 10_000)),
        ("wide grid", format!("<div style='display:grid;grid-template-columns:repeat(24,auto)'>{}", many("<i style='grid-row:span 24;grid-column:span 23'>x</i>", 5_000))),
        ("grid lines", many("<div style='display:grid;grid-template-areas:\"a a\"'><i style='grid-area:999/999/1/1'></i><i style='grid-row:999/-1'>x</i></div>", 300)),
        ("unclosed", many("<", 1_000_000)),
        ("attributes", format!("<a {}>", many("b=c ", 200_000))),
    ];
    for (name, html) in cases {
        let one = std::time::Instant::now();
        let p = page(&html);
        println!("{name}: {:?}, {} items, height {}", one.elapsed(), p.items.len(), p.height);
        assert!(one.elapsed().as_secs() < 5, "{name}");
    }
    assert!(start.elapsed().as_secs() < 30);
}

#[test]
fn paragraphs_and_margins() {
    let p = page("<p>One</p><p>Two</p>");
    // Between them is one margin, not two. A line is 19 high and stands at 15.
    let ((x1, y1), (x2, y2)) = (at(&p, "One"), at(&p, "Two"));
    assert_eq!((x1, x2, y1, y2 - y1), (0, 0, 16 + 15, 19 + 16));
    assert_eq!(p.height, 16 + 19 + 16 + 19 + 16);
    // A margin goes through a box without edges, but not through a border.
    let p = page("<div style='background:red'><p>x</p></div>");
    assert_eq!(fills(&p)[0].0, Rect { x: 0, y: 16, w: 400, h: 19 });
    let p = page("<div style='background:red;padding:1px'><p>x</p></div>");
    assert_eq!(fills(&p)[0].0, Rect { x: 0, y: 0, w: 400, h: 53 });
}

#[test]
fn lines() {
    let p = page("<p style='width:80px;margin:0'>aaaa bbbb cccc</p>");
    assert_eq!(plain(&p), "aaaa bbbb\ncccc");
    // No line starts with what belongs to the word before.
    let p = page("<p style='width:80px;margin:0'>aaaa <a href=x>bbbbb</a>, c</p>");
    assert_eq!(plain(&p), "aaaa\nbbbbb, c");
    let p = page(&format!("<p style='margin:0'>{} b</p>", "a".repeat(60)));
    assert_eq!(plain(&p), format!("{}\n{} b", "a".repeat(50), "a".repeat(10)));
    let p = page("<p style='width:40px;margin:0'>aaaaaaaa b</p>");
    assert_eq!(plain(&p), "aaaaaaaa\nb");
    let p = page("<pre style='white-space:-moz-pre-wrap'>a\nb</pre>");
    assert_eq!(plain(&p), "a\nb");
    let p = page("<p style='width:80px;margin:0;white-space:nowrap'>aaaa bbbb cccc</p>");
    assert_eq!(plain(&p), "aaaa bbbb cccc");
    let p = page("a  <b> b </b> <i>c</i>\n d<br><br>e");
    assert_eq!(plain(&p), "a b c d\ne");
    assert_eq!(at(&p, "e").1, 15 + 38);
    let p = page("<pre>\na\n  b\n\nc</pre>");
    assert_eq!(plain(&p), "a\n  b\nc");
    let p = page("<p style='text-align:right'>abc<p style='text-align:center'>abc");
    assert_eq!(texts(&p).iter().map(|t| t.1).collect::<Vec<_>>(), [376, 188]);
}

#[test]
fn links_and_names() {
    let (doc, p) = page_with("<style>body{margin:0}</style>ab <a href=/x>cd <b>ef</b></a> gh<p id=there>x", 400, &[]);
    let a = doc.find("a");
    assert_eq!((p.link_at(30, 10), p.link_at(50, 10), p.link_at(70, 10), p.link_at(5, 10)), (a, a, None, None));
    assert_eq!(p.anchor(&doc, "there"), Some(19));
    // A box that is a link can be pressed everywhere.
    let (d, b) = page_with("<style>body{margin:0}a{display:block;height:50px}</style><a href=/x>cd</a>", 400, &[]);
    assert_eq!((b.link_at(300, 40), b.link_at(300, 60)), (d.find("a"), None));
    let (d, b) = page_with("<style>body{margin:0}</style><a href=/x><div style='height:50px'>cd</div></a><p>x", 400, &[]);
    assert_eq!((b.link_at(300, 40), b.link_at(300, 60)), (d.find("a"), None));
    assert_eq!(p.anchor(&doc, "nowhere"), None);
}

#[test]
fn rules_and_their_order() {
    let color = |html: &str| match page(html).items.iter().find(|i| matches!(i, Item::Text { .. })) {
        Some(Item::Text { color, .. }) => *color & 0xFFFFFF,
        _ => panic!("no text"),
    };
    assert_eq!(color("<style>p{color:red}#a{color:blue}.b{color:lime}</style><p id=a class=b>x"), 0x0000FF);
    assert_eq!(color("<style>p{color:red!important}#a{color:blue}</style><p id=a style='color:lime'>x"), 0xFF0000);
    assert_eq!(color("<style>#a{color:blue}</style><p id=a style='color:#0f0'>x"), 0x00FF00);
    assert_eq!(color("<style>div p{color:red}div>p{color:blue}</style><div><p>x"), 0x0000FF);
    assert_eq!(color("<style>p{color:red}div>p{color:blue}</style><div><section><p>x"), 0xFF0000);
    assert_eq!(color("<style>p{color:red}h1+p{color:blue}</style><h1></h1><p>x"), 0x0000FF);
    assert_eq!(color("<style>p{color:red}p:hover,p:nope(2){color:blue}</style><p>x"), 0xFF0000);
    assert_eq!(color("<style>@media only screen\n  and\n (max-width:500px){p{color:red}}@media(min-width:500px){p{color:blue}}</style><p>x"), 0xFF0000);
    assert_eq!(color("<style>@media print{p{color:blue}}@media (prefers-color-scheme:dark){p{color:blue}}p{color:red}</style><p>x"), 0xFF0000);
    assert_eq!(color("<style>:root{--c:#ff0000}p{color:var(--c)}b{color:var(--d,blue)}</style><p>x"), 0xFF0000);
    // Variables of single elements are for what is in them; the element itself comes first.
    assert_eq!(color("<style>:root{--c:red}div{--c:#0000ff}p{color:var(--c)}</style><div><p>x</div>"), 0x0000FF);
    assert_eq!(color("<style>:root{--c:red}p{color:var(--c)}</style><div style='--d:#0000ff;--c:var(--d)'><p>x</div>"), 0x0000FF);
    assert_eq!(color("<style>:root{--c:red}p{color:var(--c)}</style><div style='--c:#0000ff'></div><p>x"), 0xFF0000);
    assert_eq!(color("<style>div{--c:red}p{color:var(--c,#0000ff)}</style><div><div style='--c:initial'><p>x</div></div>"), 0x0000FF);
    assert_eq!(color("<style>#a{--c:#0000ff}div{--c:red}p{color:var(--c)}</style><div id=a><p>x</div>"), 0x0000FF);
    assert_eq!(color("<style>[data-a='b'] i{color:rgb(0 0 255 / 50%)}</style><p data-a=b><i>x"), 0x0000FF);
    assert_eq!(color("<style>.a\\:b{color:red}</style><p class='a:b'>x"), 0xFF0000);
    assert_eq!(color("<style>p:not(:focus):not(.b){color:red}p:not(.a){color:blue}</style><p class=a>x"), 0xFF0000);
    assert_eq!(color("<style>p:is(.a,.c){color:red}:where(p){color:blue}</style><p class=c>x"), 0xFF0000);
    assert_eq!(color("<style>p{color:red}p:nth-child(2n+1){color:blue}</style><b></b><p>x"), 0xFF0000);
    assert_eq!(color("<style>p{color:red}p:nth-child(even){color:blue}</style><b></b><p>x"), 0x0000FF);
    assert_eq!(style::color("hsl(120, 100%, 50%)"), Some(0xFF00FF00));
    assert_eq!(style::color("#1234"), Some(0x44112233));
    assert_eq!(style::color("#abc"), Some(0xFFAABBCC));
}

#[test]
fn text_from_rules() {
    let p = page("<style>li{display:inline}li::after{content:' \\b7  '}li:last-child:after{content:none}b:before{content:'\\201c'}i:before{content:'\\f101'}</style><ul><li>a<li>b<li>c</ul><b>q</b><i>x</i>");
    assert_eq!(plain(&p), "a \u{B7} b \u{B7} c\n\u{201C}qx");
}

#[test]
fn what_is_hidden() {
    let hidden = [
        "display:none", "position:absolute;left:-9999px", "clip:rect(0,0,0,0);position:absolute", "text-indent:-9999px",
        "height:0;overflow:hidden", "visibility:hidden", "position:absolute;width:1px;height:1px;overflow:hidden",
    ];
    for style in hidden {
        assert_eq!(plain(&page(&format!("a<div style='{style}'>no</div>"))), "a", "{style}");
    }
    assert_eq!(plain(&page("<details><summary>More</summary>no</details>")), "\u{25B8} More\nno");
    assert_eq!(plain(&page("<details><summary>More</summary><p>no</details>")), "\u{25B8} More");
}

#[test]
fn boxes() {
    let p = page("<div style='width:100px;padding:10px;border:1px solid red;background:blue;margin:0 auto'>x</div>");
    assert_eq!(fills(&p)[0].0, Rect { x: 139, y: 0, w: 122, h: 41 });
    let p = page("<div style='width:50%;box-sizing:border-box;padding:10px;background:blue;max-width:150px'>x</div>");
    assert_eq!(fills(&p)[0].0, Rect { x: 0, y: 0, w: 150, h: 39 });
    let p = page("<div style='width:calc(100% - 40px);height:30px;background:blue'></div>");
    assert_eq!(fills(&p)[0].0, Rect { x: 0, y: 0, w: 360, h: 30 });
    for (width, w) in [("calc((100% - 40px) / 2)", 180), ("calc(2 * (10px + 1rem))", 52), ("calc(1/4*100%)", 100), ("calc(100% - max(20px,min(50px,30px)))", 370),
        ("min(100px, 50% - 10px)", 100), ("clamp(10px, 500px, 120px)", 120), ("calc(-1 * -30px)", 30), ("calc(5px*var(--n,3))", 15),
        ("calc(10px / 0)", 400), ("calc(10px * 2px)", 400), ("calc(3 + 2px)", 400), ("calc()", 400)] {
        let p = page(&format!("<div style='width:{width};height:30px;background:blue'></div>"));
        assert_eq!(fills(&p)[0].0.w, w, "{width}");
    }
    let deep = format!("<p style='width:{}1px{}'>x", "calc(".repeat(300), ")".repeat(300));
    assert_eq!(at(&page(&deep), "x").0, 0);
    // Margins stay in boxes that are separate from what is around them.
    let p = page("<style>p{margin:20px 0}</style><div style='position:absolute;top:0'><p>a</div><div style='display:flex'><div><p>b</div></div><div style='overflow:hidden'><p>c</div>");
    assert_eq!((at(&p, "a").1, at(&p, "b").1, at(&p, "c").1), (at(&p, "b").1, at(&p, "a").1, at(&p, "b").1 + 59));
    let p = page("<span style='background:blue;padding:2px 5px'>ab</span>c");
    assert_eq!((fills(&p)[0].0.w, at(&p, "ab").0, at(&p, "c").0), (26, 5, 26));
}

#[test]
fn floats() {
    let p = page("<div style='float:left;width:100px;height:30px'>L</div><div style='float:right;width:50px'>R</div>aaaa<p style='clear:both;margin:0'>below");
    assert_eq!((at(&p, "L").0, at(&p, "R").0, at(&p, "aaaa").0), (0, 350, 100));
    assert_eq!(at(&p, "below"), (0, 45));
    // A box after the content makes it reach around the floats.
    let p = page("<style>.r:after{content:' ';display:table;clear:both}</style><div class=r><div style='float:left;height:30px'>L</div></div><div class=r><div style='float:left'>M</div></div>");
    assert_eq!((at(&p, "L"), at(&p, "M")), ((0, 15), (0, 45)));
    // Text is beside it, then below it.
    let p = page("<div style='float:left;width:360px;height:19px'></div>aaaa bbbb cccc");
    assert_eq!(texts(&p).iter().map(|t| (t.1, t.2)).collect::<Vec<_>>(), [(360, 15), (0, 34)]);
}

#[test]
fn flex() {
    let p = page("<div style='display:flex;gap:10px'><div>aa</div><div style='flex:1;background:red'>bb</div><div>cc</div></div>");
    assert_eq!((at(&p, "aa").0, at(&p, "bb").0, at(&p, "cc").0), (0, 26, 384));
    assert_eq!(fills(&p)[0].0.w, 348);
    let p = page("<div style='display:flex;justify-content:space-between'><b>aa</b><b>bb</b></div>");
    assert_eq!((at(&p, "aa").0, at(&p, "bb").0), (0, 384));
    let p = page("<div style='display:flex;flex-wrap:wrap'><div style='width:250px'>a</div><div style='width:250px'>b</div></div>");
    assert_eq!((at(&p, "a"), at(&p, "b")), ((0, 15), (0, 34)));
    let p = page("<div style='display:flex;align-items:center'><div style='height:59px'>a</div><div>b</div></div>");
    assert_eq!((at(&p, "a").1, at(&p, "b").1), (15, 35));
    let p = page("<div style='display:flex'><b>aa</b><b style='margin-left:auto'>bb</b></div>");
    assert_eq!(at(&p, "bb").0, 384);
}

#[test]
fn grids() {
    let p = page("<style>div{display:grid;grid-template-columns:repeat(2,1fr);gap:20px}</style><div><p>a<p>b<p>c</div>");
    assert_eq!((at(&p, "a").0, at(&p, "b").0, at(&p, "c").0), (0, 210, 0));
    assert_eq!(at(&p, "a").1, at(&p, "b").1);
    let p = page("<style>div{display:grid;grid-template-columns:repeat(auto-fill,minmax(100px,1fr))}</style><div><b>a</b><b>b</b><b>c</b><b>d</b><b>e</b></div>");
    assert_eq!((at(&p, "d").0, at(&p, "e").0), (300, 0));
    let p = page("<style>div{display:grid;grid-template-columns:100px 1fr}i{grid-column:1/-1}</style><div><i>a</i><b>b</b><b>c</b></div>");
    assert_eq!((at(&p, "a").0, at(&p, "b").0, at(&p, "c").0, at(&p, "c").1), (0, 0, 100, 34));
}

#[test]
fn tables() {
    let p = page("<table cellspacing=0 cellpadding=0><tr><td>aaaa<td>b<tr><td>c<td>dddd</table>");
    assert_eq!((at(&p, "aaaa"), at(&p, "b"), at(&p, "c"), at(&p, "dddd")), ((0, 15), (32, 15), (0, 34), (32, 34)));
    let p = page("<table cellspacing=0 cellpadding=0 width=100%><tr><td colspan=2>wide<tr><td width=100>c<td>d</table>");
    assert_eq!(at(&p, "d").0 , 100 + (400 - 108) * 101 / 110);
    let p = page("<table cellspacing=0 cellpadding=0><tr><td rowspan=2>a<td>b<tr><td>c</table>");
    assert_eq!((at(&p, "a"), at(&p, "b"), at(&p, "c")), ((0, 24), (8, 15), (8, 34)));
    // More than fits wraps, and the table is not wider than the page.
    let words = "word ".repeat(40);
    let p = page(&format!("<table><tr><td>{words}<td>{words}</table>"));
    assert_eq!(p.width, 400);
}

#[test]
fn lists() {
    let p = page("<ol start=9><li>a<li>b</ol><ul><li>c</ul><ul style='list-style:none'><li>d</ul>");
    assert_eq!(texts(&p).iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["9.", "a", "10.", "b", "\u{2022}", "c", "d"]);
    assert_eq!((at(&p, "a").0, at(&p, "9.").0), (40, 16));
    let p = page("<ol style='list-style:lower-roman'><li value=14>a</ol>");
    assert_eq!(texts(&p)[0].0, "xiv.");
}

#[test]
fn images() {
    let image = |html: &str, images: &[(usize, (i32, i32))]| {
        let (_, p) = page_with(html, 400, images);
        p.items.iter().find_map(|i| if let Item::Image { rect, .. } = i { Some((rect.w, rect.h)) } else { None })
    };
    assert_eq!(image("<img src=a width=50 height=20>", &[]), Some((50, 20)));
    assert_eq!(image("<img src=a>", &[(3, (30, 40))]), Some((30, 40)));
    assert_eq!(image("<img src=a width=60>", &[(3, (30, 40))]), Some((60, 80)));
    assert_eq!(image("<body style=margin:0><img src=a>", &[(3, (800, 400))]), Some((400, 200)));
    assert_eq!(image("<img src=a alt=words>", &[]), None);
    assert_eq!(plain(&page("<img src=a alt=words>")), "words");
    assert_eq!(image("<canvas>not shown</canvas>", &[]), Some((300, 150)));
    assert_eq!(image("<canvas width=600 height=30 style='width:200px'>", &[]), Some((200, 10)));
    assert_eq!(plain(&page("a<canvas>b</canvas>c")), "ac");
    let field = |html: &str| page(html).items.iter().find_map(|i| if let Item::Field { rect, .. } = i { Some((rect.w, rect.h)) } else { None });
    assert_eq!(field("<audio controls src=a>old</audio>"), Some((300, 40)));
    assert_eq!(field("<audio src=a>old</audio>"), None);
    assert_eq!(field("<iframe src=a>old</iframe>"), Some((300, 150)));
    assert_eq!(field("<iframe width=200 height=3 src=a></iframe>"), Some((200, 3)));
    assert_eq!(field("<video width=200 height=100><source src=a>old</video>"), Some((200, 100)));
    // Once it is known how large a film is.
    let film = |html: &str| page_with(html, 400, &[(3, (320, 180))]).1.items.iter().find_map(|i| if let Item::Field { rect, .. } = i { Some((rect.w, rect.h)) } else { None });
    for (html, size) in [("<video src=a>", (320, 180)), ("<video src=a width=160>", (160, 90)), ("<video src=a height=90>", (160, 90)), ("<video src=a width=50 height=50>", (50, 50)), ("<video src=a style='width:32px'>", (32, 18))] {
        assert_eq!(film(html), Some(size), "{html}");
    }
}

fn nothing(_: usize) -> Option<String> {
    None
}

#[test]
fn forms() {
    let (mut doc, p) = page_with(
        "<form action='/find?old=1'><input name=q value='a b'><input type=hidden name=h value=é><input type=checkbox name=c><select name=s><option value=1>One<option>Two</select><input type=submit name=go value=Go><input type=submit name=no></form><button>x",
        600, &[]);
    let find = |doc: &Document, kind: &str| (0..doc.nodes.len()).find(|n| doc.attr(*n, "type") == Some(kind)).unwrap();
    let go = find(&doc, "submit");
    let place = p.items.iter().find_map(|i| if let Item::Link { node, rect } = i { (*node == go).then_some(*rect) } else { None }).unwrap();
    assert_eq!(p.link_at(place.x + 5, place.y + 5), Some(go));
    assert_eq!(doc.submit(go, &nothing, "x").unwrap().address, "/find?q=a+b&h=%C3%A9&s=1&go=Go");
    let q = doc.find("input").unwrap();
    let (c, s) = (find(&doc, "checkbox"), doc.find("select").unwrap());
    assert!(doc.press(c) && doc.press(s) && !doc.press(q));
    assert_eq!(doc.submit(q, &|n| (n == q).then(|| "x&y".to_string()), "x").unwrap().address, "/find?q=x%26y&h=%C3%A9&c=on&s=Two&go=Go");
    assert!(doc.submit(doc.find("button").unwrap(), &nothing, "x").is_err());
    let send = |html: &str| {
        let doc = Document::parse(html);
        doc.submit(find(&doc, "submit"), &nothing, "LINE").unwrap()
    };
    let sent = |address: &str, kind: &str, data: &str| Submission { address: address.into(), post: Some(Post { kind: kind.into(), data: data.into(), files: vec![] }) };
    let usual = "application/x-www-form-urlencoded";
    let login = "<form id=f method=POST action='/in?a=1#x'><input name=user value=me><input type=password name=pw value='a&b'><textarea name=t>1\n2</textarea></form>";
    assert_eq!(send(&(login.to_string() + "<input type=submit form=f>")), sent("/in?a=1", usual, "user=me&pw=a%26b&t=1%0D%0A2"));
    assert_eq!(send("<form><input name=q value=1><button type=submit formmethod=post formaction=/x>"), sent("/x", usual, "q=1"));
    let parts = "multipart/form-data; boundary=LINE";
    assert_eq!(send("<form method=post enctype=multipart/form-data><input name='a\"' value=b><input type=submit>"),
        sent("", parts, "--LINE\r\nContent-Disposition: form-data; name=\"a%22\"\r\n\r\nb\r\n--LINE--\r\n"));

    struct Chosen;
    impl Entered for Chosen {
        fn text(&self, _: usize) -> Option<String> {
            None
        }
        fn file(&self, n: usize) -> Option<String> {
            (n % 2 == 1).then(|| "my \"cat\"\r\n.png".into())
        }
    }
    // Nodes 4 and 5: only the second has a file.
    let doc = Document::parse("<form method=post enctype=multipart/form-data><input type=file name=a><input type=file name=b><input type=submit>");
    let post = doc.submit(find(&doc, "submit"), &Chosen, "LINE").unwrap().post.unwrap();
    let (before, after) = post.data.split_at(post.files[0].0);
    assert_eq!((post.files.len(), post.files[0].1), (1, 5));
    assert_eq!(before, "--LINE\r\nContent-Disposition: form-data; name=\"a\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n\
        --LINE\r\nContent-Disposition: form-data; name=\"b\"; filename=\"my %22cat%22%0D%0A.png\"\r\nContent-Type: image/png\r\n\r\n");
    assert_eq!(after, "\r\n--LINE--\r\n");
    let doc = Document::parse("<p><form><input type=file name=b><input type=submit>");
    assert_eq!(doc.submit(find(&doc, "submit"), &Chosen, "LINE").unwrap().address, "?b=my+%22cat%22%0D%0A.png");
}

#[test]
fn the_text_of_a_page() {
    let p = page("<p>One <b>two</b> three four five six seven<br><br>eight<ul><li>nine</ul><table cellspacing=0><td>ten<td>eleven</table><pre>a  b\n\nc</pre>");
    let t = PageText::new(&p);
    assert_eq!(t.text(), "One two three four five six seven\n\neight\nnine\tten\televen\na  b\n\nc".replace("nine\t", "nine\n"));
    // Over the end of a line and the border between elements, in any case.
    let found = t.find("TWO  three".replace("  ", " ").as_str());
    assert_eq!(found.iter().map(|r| &t.text()[r.clone()]).collect::<Vec<_>>(), ["two three"]);
    assert_eq!(t.find("e").len(), t.text().matches('e').count());
    assert!(t.find(" ").is_empty() && t.find("nope").is_empty() && t.find("sevenn").is_empty());
    let narrow = page_with("<style>body{margin:0}</style>aaaa bbbb cccc éÉ", 50, &[]).1;
    let t = PageText::new(&narrow);
    assert_eq!(t.text(), "aaaa bbbb cccc éÉ");
    assert_eq!((t.find("BBBB cc").len(), t.find("éé").len(), t.find("é").len()), (1, 1, 2));
    // Marked on two lines.
    let pieces = t.pieces(t.find("aa bb")[0].clone());
    assert_eq!(pieces.iter().map(|p| p.1.clone()).collect::<Vec<_>>(), [2..4, 0..2]);
    // Letters are 8 wide and lines 18 or so high.
    let (x, y) = at(&narrow, "bbbb");
    assert_eq!(t.at(&narrow, &Even, x + 17, y - 5), Some(7));
    assert_eq!((t.at(&narrow, &Even, -50, y), t.at(&narrow, &Even, 900, y)), (Some(5), Some(9)));
    assert_eq!((t.at(&narrow, &Even, 0, -99), t.at(&narrow, &Even, 900, 9999)), (Some(0), Some(t.text().len())));
    assert!(t.is_on(&narrow, x, y - 5) && !t.is_on(&narrow, x + 200, y));
    assert_eq!((t.word(7), t.word(4), t.paragraph(7)), (5..9, 0..4, 0..t.text().len()));
    assert_eq!(PageText::new(&page("")).at(&page(""), &Even, 0, 0), None);
}

#[test]
fn addresses() {
    assert_eq!(encode_address(" /a b?q=é\n#x "), "/a%20b?q=%C3%A9#x");
    let doc = Document::parse("<link rel=stylesheet href=a.css><link rel='alternate stylesheet' href=b><link rel=icon href=c><link rel=stylesheet media=print href=d>");
    assert_eq!(style_sheets(&doc), vec![Wanted { node: 2, address: "a.css".into() }]);
}

#[test]
fn records() {
    let d = Document::parse("<title>t</title><p class=a id=b>One &amp; <b>two</b><br>");
    let (copy, keys) = Document::from_records(&d.to_records()).unwrap();
    assert_eq!(format!("{d:?}"), format!("{copy:?}"));
    assert_eq!(keys, (0..d.nodes.len() as u32).collect::<Vec<_>>());
    assert_eq!(Document::from_records("").unwrap().0.nodes.len(), 1);
    // Broken ones: a parent that comes later, one that is a text, missing parts.
    let bad = |parts: &[&str]| Document::from_records(&parts.join("\0")).is_none();
    assert!(bad(&["1", "1", "p", "0"]) && bad(&["0", "1", "", "x", "1", "2", "p", "0"]));
    assert!(bad(&["0", "1", "p", "2", "a", "b"]) && bad(&["0", "1", "p", "-1"]) && bad(&["0"]) && bad(&["x", "1", "p", "0"]));
    // Too deep.
    let deep: Vec<String> = (0..5000).map(|i| format!("{i}\0{i}\0b\00")).collect();
    let (d, _) = Document::from_records(&deep.join("\0")).unwrap();
    let mut n = d.nodes.len() - 1;
    let mut depth = 0;
    while n != 0 {
        (n, depth) = (d.nodes[n].parent, depth + 1);
    }
    assert!(depth <= html::MAX_DEPTH + 1);
}

#[test]
fn where_things_are() {
    let doc = Document::parse("<style>body{margin:0}</style><div id=a style='padding:10px'>ab<i id=b>cd <b id=c>ef</b></i></div><p id=d hidden>x</p>");
    let mut sheet = Sheet::default();
    sheet.add("body{margin:0}", 400);
    let p = layout_with(&doc, &Styles::new(&doc, &sheet, 400, 600), &BTreeMap::new(), &Even, (400, 600), true);
    let id = |id: &str| (0..doc.nodes.len()).find(|n| doc.attr(*n, "id") == Some(id)).unwrap();
    let boxes = p.boxes(&doc);
    assert_eq!(boxes[&id("a")], Rect { x: 0, y: 0, w: 400, h: 39 });
    assert_eq!((boxes[&id("b")].x, boxes[&id("b")].w, boxes[&id("c")].x, boxes.contains_key(&id("d"))), (26, 24, 50, false));
    assert_eq!([(12, 20), (30, 20), (55, 20), (300, 20)].map(|(x, y)| p.node_at(x, y).unwrap()), ["a", "b", "c", "a"].map(id));
    assert_eq!(p.node_at(5, 300), None);
}

#[test]
fn comments() {
    let html = "<!doctype html><!--top--><head><link rel=a><!-- x --></head><body>a<!-- -->b<!---->c<p id=p>d<!>e</p><!-- open <b>f";
    let (plain, full) = (Document::parse(html), Document::parse_with_comments(html));
    assert_eq!(full.nodes.iter().filter(|n| n.tag == "!--").count(), 6);
    // What both have, has the same number.
    let (doc, keys) = Document::from_records(&full.to_records()).unwrap();
    for (n, key) in keys.iter().enumerate().skip(1) {
        if let Some(same) = plain.nodes.get(*key as usize) {
            assert_eq!(same.tag, doc.nodes[n].tag);
            assert!(same.text.starts_with(&doc.nodes[n].text));
        }
    }
    let link = keys[doc.find("link").unwrap()] as usize;
    assert_eq!(plain.tag(link), "link");
    assert_eq!(keys.iter().collect::<alloc::collections::BTreeSet<_>>().len(), keys.len());
}

/// The first box with this colour.
fn of_color(p: &Page, color: u32) -> (i32, i32, i32, i32) {
    let found = fills(p).into_iter().find(|f| f.1 == 0xFF00_0000 | color);
    found.map_or((-1, -1, -1, -1), |(r, _)| (r.x, r.y, r.w, r.h))
}

const RED: u32 = 0xFF0000;
const BLUE: u32 = 0x0000FF;
const LIME: u32 = 0x00FF00;

#[test]
fn placed_by_hand() {
    let css = "<style>body{margin:0}div{position:absolute}.a{position:relative;margin:50px;width:200px;height:100px;border:10px solid lime}
        .r{background:red}.b{background:blue}</style>";
    let of = |inside: &str| page(&format!("{css}<div class=a>{inside}</div><p>after"));
    // From each edge, inside of the border.
    let p = of("<div class=r style='top:5px;left:6px;width:20px;height:30px'></div><div class=b style='right:0;bottom:0;width:20px;height:30px'></div>");
    assert_eq!(of_color(&p, RED), (66, 65, 20, 30));
    assert_eq!(of_color(&p, BLUE), (240, 130, 20, 30));
    // Stretched between edges, sizes in percent, and in the middle.
    assert_eq!(of_color(&of("<div class=r style='inset:0 10px'></div>"), RED), (70, 60, 180, 100));
    assert_eq!(of_color(&of("<div class=r style='width:50%;height:100%;top:0'></div>"), RED), (60, 60, 100, 100));
    assert_eq!(of_color(&of("<div class=r style='inset:0;margin:auto;width:40px;height:20px'></div>"), RED), (140, 100, 40, 20));
    let p = of("<div class=r style='top:50%;left:50%;transform:translate(-50%,-50%);width:40px;height:20px'></div>");
    assert_eq!(of_color(&p, RED), (140, 100, 40, 20));
    // It takes no room, and without edges stays where it would be.
    let p = of("<p style='margin:0;height:40px'></p><div class=r>abcd</div>");
    assert_eq!(of_color(&p, RED), (60, 100, 32, 19));
    assert_eq!(at(&p, "after"), (0, 235));
    // What is far outside of an element that cuts is not there, and makes the page no wider.
    let p = of("<div class=r style='left:900px;width:20px;height:30px'></div>");
    assert!(p.width == 400 && of_color(&p, RED).0 == 960);
    let p = page(&format!("{css}<div class=a style='overflow:hidden'><div class=r style='left:900px;width:20px;height:30px'></div></div>"));
    assert_eq!(of_color(&p, RED).0, -1);
    // Relative ones keep their room.
    let p = page("<style>body,p{margin:0}</style><p style='position:relative;top:10px;left:5px;background:red'>x</p><p style='background:blue'>y</p>");
    assert_eq!((of_color(&p, RED).1, of_color(&p, BLUE).1), (10, 19));
}

#[test]
fn above_each_other() {
    let order = |html: &str| {
        let p = page(&format!("<style>*{{margin:0}}div{{width:50px;height:50px}}.r{{background:red}}.b{{background:blue}}.l{{background:lime}}.p{{position:absolute;top:0}}</style>{html}"));
        fills(&p).iter().map(|f| match f.1 & 0xFFFFFF { RED => 'r', BLUE => 'b', LIME => 'l', _ => '?' }).collect::<String>()
    };
    assert_eq!(order("<div class='p r'></div><div class=b></div>"), "br");
    assert_eq!(order("<div class='p r' style='z-index:-1'></div><div class=b></div>"), "rb");
    assert_eq!(order("<div class='p r' style='z-index:2'></div><div class='p b' style='z-index:1'></div>"), "br");
    // One without a height of its own leaves those in it on their own; one with a height does not.
    assert_eq!(order("<div class='p r'><div class='p b' style='z-index:5'></div></div><div class='p l' style='z-index:1'></div>"), "rlb");
    assert_eq!(order("<div class='p r' style='z-index:0'><div class='p b' style='z-index:5'></div></div><div class='p l' style='z-index:1'></div>"), "rbl");
    // Behind the content, but in front of the background of its own.
    assert_eq!(order("<div class='r' style='position:relative;z-index:0'><div class='p b' style='z-index:-1'></div><div class=l></div></div>"), "rbl");
}

#[test]
fn stays_in_the_window() {
    let mut p = page("<style>*{margin:0}</style><div style='position:fixed;bottom:0;width:100%;height:20px;background:red'></div>
        <section style='padding-top:100px'><h1 style='position:sticky;top:10px;height:30px;background:blue'></h1><div style='height:500px'></div></section>
        <div style='height:2000px'>");
    assert_eq!(p.height, 2630);
    let mut at = |to| {
        p.scrolled(to);
        (of_color(&p, RED).1 - to, of_color(&p, BLUE).1 - to)
    };
    assert_eq!(at(0), (580, 100));
    assert_eq!(at(50), (580, 50));
    assert_eq!(at(300), (580, 10));
    // Only as long as what it is in can be seen.
    assert_eq!(at(620), (580, -20));
    assert_eq!(at(0), (580, 100));
}

#[test]
fn grids_with_places() {
    let css = "<style>*{margin:0}i{font-style:normal;display:block}.g{display:grid;width:300px;gap:10px;grid-template-columns:50px 1fr}
        .r{background:red}.b{background:blue}.l{background:lime}</style>";
    let p = page(&format!("{css}<div class=g style='grid-template-areas:\"h h\" \"s m\"'><i class=l style='grid-area:m;height:80px'></i><i class=r style='grid-area:h;height:20px'></i><i class=b style='grid-area:s'></i></div>"));
    assert_eq!(of_color(&p, RED), (0, 0, 300, 20));
    assert_eq!(of_color(&p, BLUE), (0, 30, 50, 80));
    assert_eq!(of_color(&p, LIME), (60, 30, 240, 80));
    let p = page(&format!("{css}<div class=g><i class=r style='grid-row:1/3;height:50px'></i><i class=b style='height:10px'></i><i class=l style='height:30px'></i></div>"));
    assert_eq!((of_color(&p, BLUE), of_color(&p, LIME)), ((60, 0, 240, 10), (60, 20, 240, 30)));
    // As wide as its content.
    let p = page(&format!("{css}<div class=g style='grid-template-columns:auto 1fr'><i class=r>abc</i><i class=b>d</i></div>"));
    assert_eq!((of_color(&p, RED).2, of_color(&p, BLUE).0), (24, 34));
}

#[test]
fn uses_the_height() {
    let p = page("<style>*{margin:0}</style><div style='display:flex;height:100px;align-items:center'><i style='background:red;height:20px;width:9px'></i></div>");
    assert_eq!(of_color(&p, RED).1, 40);
    let p = page("<style>*{margin:0}</style><div style='display:flex;flex-direction:column;justify-content:center;min-height:100vh'><p style='background:red;height:20px'></p></div>");
    assert_eq!((of_color(&p, RED).1, p.height), (290, 600));
    let p = page("<style>*{margin:0}</style><div style='height:100px'><p style='background:red;height:50%'></p></div>");
    assert_eq!(of_color(&p, RED).3, 50);
}

#[test]
fn pictures_behind_elements() {
    use crate::style::{Fit, Length};
    let of = |css: &str| {
        let doc = Document::parse(&format!("<p style='{css}'>x"));
        let styles = Styles::new(&doc, &Sheet::default(), 600, 600);
        styles.of(&doc, doc.find("p").unwrap()).ground.as_deref().cloned()
    };
    let g = of("background:url(\"A b.PNG\") no-repeat center / cover, #fff").unwrap();
    assert_eq!((&*g.address, g.fit, g.repeat), ("A b.PNG", Fit::Cover, [false; 2]));
    assert_eq!(g.at[0], Length::Is { px: 0, percent: 50.0 });
    let g = of("background-image:linear-gradient(red,blue),url(x.jpg);background-size:20px;background-position:right 5px").unwrap();
    assert_eq!((&*g.address, g.fit, g.at[1]), ("x.jpg", Fit::Size(Length::px(20), Length::Auto), Length::px(5)));
    assert!(of("background:url(x.png);background:red").is_none() && of("background-size:cover").is_none());
    let p = page("<p style='background:red url(x.png)'>x");
    assert!(matches!(p.items[..], [Item::Fill { .. }, Item::Ground { .. }, ..]));
}

#[test]
fn counted_among_others() {
    let red = |selector: &str| {
        let p = page(&format!("<style>{selector}{{color:red}}</style><b>1</b><i>2</i><b>3</b><i>4</i><b>5</b>"));
        p.items.iter().filter_map(|i| if let Item::Text { text, color: 0xFFFF0000, .. } = i { Some(text.as_str()) } else { None }).collect::<String>()
    };
    assert_eq!(red("b:nth-of-type(2)"), "3");
    assert_eq!((red("i:first-of-type"), red("i:last-of-type"), red("b:last-of-type")), ("2".into(), "4".into(), "5".into()));
    assert_eq!((red("b:nth-last-child(1)"), red("i:nth-last-of-type(2n)"), red("i:only-of-type")), ("5".into(), "2".into(), "".into()));
}

/// A button with an icon and a label in a grid is as wide as both, not as its columns
/// times the widest.
#[test]
fn grids_as_wide_as_needed() {
    let css = "<style>.r{display:flex}.g{display:grid;grid-template-columns:min-content minmax(0,auto) min-content;grid-template-areas:'i t e'}.g i{grid-area:i;width:10px;height:10px}.g b{grid-area:t}</style>";
    let p = page(&format!("{css}<div class=r><div class=g><i></i><b>label</b></div><p>next</p></div>"));
    assert_eq!((at(&p, "label").0, at(&p, "next").0), (10, 50));
    // Too little room: the label keeps its width.
    let p = page(&format!("{css}<div class=r style='width:20px'><div class=g><i></i><b>label</b></div><p>next</p></div>"));
    assert_eq!(at(&p, "next").0, 50);
    // Equal shares are all as wide as the widest needs.
    let p = page("<div style='display:flex'><div style='display:grid;grid-template-columns:1fr 1fr;gap:4px'><b>ab</b><b>label</b></div><p>next</p></div>");
    assert_eq!((at(&p, "label").0, at(&p, "next").0), (44, 84));
}

#[test]
fn under_the_mouse() {
    let mut doc = Document::parse("<style>.menu ul{display:none}.menu:hover ul{display:block}a:not(:hover){color:red}</style><div class=menu id=m><b>Menu</b><ul><li>one</ul></div><a href=/x>x</a><p>y");
    let mut sheet = css::Sheet::default();
    sheet.add(&doc.text(doc.find("style").unwrap()), 400);
    assert!(sheet.has_hover());
    let texts = |doc: &Document| {
        let styles = style::Styles::new(doc, &sheet, 400, 300);
        layout(doc, &styles, &Default::default(), &Even, 400).items.iter().filter(|i| matches!(i, Item::Text { .. })).count()
    };
    let (b, p) = (doc.find("b").unwrap(), doc.find("p").unwrap());
    assert!(sheet.hover_matters(&doc, &doc.chain(b)) && !sheet.hover_matters(&doc, &doc.chain(p)));
    let before = texts(&doc);
    doc.over = doc.chain(b);
    assert!(texts(&doc) > before);
    doc.over = doc.chain(p);
    assert_eq!(texts(&doc), before);
}

#[test]
fn a_click_is_for_what_is_on_top() {
    let over = "position:absolute;left:0;top:0;width:200px;height:100px";
    let hit = |more: &str| {
        let doc = Document::parse(&format!("<body style='margin:0'><button id=a style='width:50px;height:40px'>a</button><div id=b style='{over};{more}'><i id=c style='position:absolute;left:150px;pointer-events:auto'>c</i></div>"));
        let p = layout_with(&doc, &Styles::new(&doc, &Sheet::default(), 400, 600), &BTreeMap::new(), &Even, (400, 600), true);
        [(10, 10), (152, 10)].map(|(x, y)| doc.attr(p.node_at(x, y).unwrap(), "id").unwrap_or("").to_string())
    };
    assert_eq!(hit(""), ["b", "c"]);
    assert_eq!(hit("pointer-events:none"), ["a", "c"]);
    assert_eq!(hit("visibility:hidden"), ["a", ""]);
}

#[test]
fn a_padding_makes_room_for_a_picture() {
    let doc = Document::parse("<body style='margin:0'><div style='width:400px;height:0;padding-top:50%;overflow:hidden;position:relative'><img id=a style='position:absolute;top:0;width:100%;height:100%'></div>
        <div style='width:80px;height:60px'><img id=b style='display:block;width:100%;height:100%'></div><img id=c style='min-width:1px;min-height:1px'><div style='height:0;overflow:hidden'><b id=d>x</b></div>");
    let p = layout_with(&doc, &Styles::new(&doc, &Sheet::default(), 500, 600), &BTreeMap::new(), &Even, (500, 600), true);
    let size = |id: &str| p.items.iter().find_map(|i| match i {
        Item::Box { node, rect } if doc.attr(*node, "id") == Some(id) => Some((rect.w, rect.h)),
        _ => None,
    });
    assert_eq!(["a", "b", "c", "d"].map(size), [Some((400, 250)), Some((80, 60)), Some((1, 1)), None]);
}

#[test]
fn a_least_width_of_nothing_lets_the_words_be_cut() {
    let width = |more: &str| {
        let doc = Document::parse(&format!("<body style='margin:0'><div style='display:flex;width:300px'><div style='flex:none;width:200px'>a</div><div id=b style='flex:1;{more}'><p style='white-space:nowrap;overflow:hidden'>many many many many words</p></div></div>"));
        let p = layout_with(&doc, &Styles::new(&doc, &Sheet::default(), 500, 600), &BTreeMap::new(), &Even, (500, 600), true);
        p.items.iter().find_map(|i| match i {
            Item::Box { node, rect } if doc.attr(*node, "id") == Some("b") => Some(rect.w),
            _ => None,
        })
    };
    assert!(width("") > Some(100));
    assert_eq!(width("min-width:0"), Some(100));
}

#[test]
fn overflow_clips() {
    let view = Rect { x: 0, y: 0, w: 400, h: 600 };
    let fill_of = |p: &Page, color: u32| {
        p.items.iter().enumerate().find(|(_, i)| matches!(i, Item::Fill { color: c, .. } if *c & 0xFFFFFF == color))
            .map(|(idx, i)| {
                let Item::Fill { rect, .. } = *i else { unreachable!() };
                (rect, p.clip_rect(idx, (0, 0), view))
            })
    };
    let page_boxes = |html: &str| {
        let doc = Document::parse(&format!("<body style='margin:0'>{html}"));
        let p = layout_with(&doc, &Styles::new(&doc, &Sheet::default(), 400, 600), &BTreeMap::new(), &Even, (400, 600), true);
        (doc, p)
    };

    // Simple cut at the padding box; container's own background and border are not cut.
    for kw in ["hidden", "clip"] {
        let p = page(&format!("<div style='width:100px;height:40px;border:5px solid lime;padding:4px;background:blue;overflow:{kw}'><div style='width:200px;height:150px;background:red'></div></div><p style='margin:0'>after"));
        assert_eq!(fill_of(&p, BLUE).unwrap(), (Rect { x: 0, y: 0, w: 118, h: 58 }, view), "{kw}");
        assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 5, y: 5, w: 108, h: 48 }, "{kw}");
        assert_eq!(at(&p, "after").1, 58 + 15, "{kw}");
    }
    // max-height cuts when overflow-y is hidden.
    let p = page("<div style='width:100px;max-height:30px;overflow:hidden'><div style='height:120px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 100, h: 30 });

    // auto and scroll never cut.
    for kw in ["auto", "scroll"] {
        let p = page(&format!("<div style='width:100px;height:40px;overflow:{kw}'><div style='width:200px;height:150px;background:red'></div></div>"));
        assert_eq!(fill_of(&p, RED).unwrap().1, view, "{kw}");
    }

    // One axis at a time and two-value shorthand.
    let p = page("<div style='width:100px;height:40px;overflow:hidden auto'><div style='width:200px;height:150px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 100, h: 600 });
    let p = page("<div style='width:100px;height:40px;overflow:visible clip'><div style='width:200px;height:150px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 400, h: 40 });
    let p = page("<div style='width:100px;height:40px;overflow-x:hidden;overflow-y:visible'><div style='width:200px;height:150px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 100, h: 600 });
    let p = page("<div style='width:100px;height:40px;overflow:hidden;overflow-x:visible'><div style='width:200px;height:150px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 400, h: 40 });
    // An absolute child outside only on the uncut axis is kept.
    let p = page("<div style='position:relative;width:100px;height:40px;overflow-x:hidden;overflow-y:visible'><div style='position:absolute;top:120px;left:10px;width:20px;height:20px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap(), (Rect { x: 10, y: 120, w: 20, h: 20 }, Rect { x: 0, y: 0, w: 100, h: 600 }));

    // Nested clips intersect.
    let p = page("<div style='width:100px;height:100px;overflow:hidden'><div style='margin-left:40px;margin-top:30px;width:100px;height:100px;overflow:hidden'><div style='width:100px;height:100px;background:red'></div></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 40, y: 30, w: 60, h: 70 });

    // Absolute whose containing block is outside escapes; one inside is clipped; fixed is never clipped.
    let p = page("<div style='position:relative'><div style='width:80px;height:30px;overflow:hidden'><div style='position:absolute;left:120px;top:5px;width:20px;height:20px;background:red'></div></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap(), (Rect { x: 120, y: 5, w: 20, h: 20 }, view));
    let p = page("<div style='width:80px;height:30px;overflow:hidden'><div style='position:relative;height:20px'><div style='position:absolute;left:50px;top:5px;width:60px;height:20px;background:red'></div></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 80, h: 30 });
    let p = page("<div style='position:relative;width:80px;height:30px;overflow:hidden'><div style='position:fixed;left:120px;top:5px;width:20px;height:20px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap(), (Rect { x: 120, y: 5, w: 20, h: 20 }, view));

    // html and body never cut.
    let doc = Document::parse("<html style='overflow:hidden;height:20px'><body style='margin:0;overflow:hidden;height:20px'><div style='width:200px;height:150px;background:red'></div>");
    let p = layout(&doc, &Styles::new(&doc, &Sheet::default(), 400, 600), &BTreeMap::new(), &Even, 400);
    assert!(p.clips.is_empty());
    assert_eq!(fill_of(&p, RED).unwrap().1, view);

    // Zero-size clip hides content.
    let p = page("<div style='width:0;height:40px;overflow:hidden'><div style='width:50px;height:40px;background:red'></div></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 0, h: 40 });

    // z-index reordering preserves the clip; negative z-index inside a clipping stacking context is clipped while background is not.
    let p = page("<div style='width:80px;height:30px;overflow:hidden'><div style='position:relative;z-index:10;width:150px;height:60px;background:red'></div></div><div style='position:relative;z-index:1;width:200px;height:100px;background:blue'></div>");
    let red_idx = p.items.iter().position(|i| matches!(i, Item::Fill { color, .. } if *color & 0xFFFFFF == RED)).unwrap();
    let blue_idx = p.items.iter().position(|i| matches!(i, Item::Fill { color, .. } if *color & 0xFFFFFF == BLUE)).unwrap();
    assert!(red_idx > blue_idx);
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 80, h: 30 });
    let p = page("<div style='position:relative;z-index:0;width:80px;height:30px;overflow:hidden;background:blue'><div style='position:absolute;z-index:-1;left:0;top:0;width:150px;height:60px;background:red'></div></div>");
    assert_eq!(fill_of(&p, BLUE).unwrap().1, view);
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 0, w: 80, h: 30 });

    // Clips inside fixed and sticky elements move with them; an outer static clip stays put.
    let mut p = page("<div style='position:fixed;top:10px;left:0;width:80px;height:30px;overflow:hidden'><div style='height:100px;background:red'></div></div>
        <div style='height:200px;width:120px;overflow:hidden'><div style='position:sticky;top:20px;height:40px;overflow:hidden'><div style='height:120px;background:blue'></div></div><div style='height:20px;background:lime'></div></div>
        <div style='height:1000px'></div>");
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 10, w: 80, h: 30 });
    assert_eq!(fill_of(&p, BLUE).unwrap().1, Rect { x: 0, y: 0, w: 120, h: 40 });
    assert_eq!(fill_of(&p, LIME).unwrap().1, Rect { x: 0, y: 0, w: 120, h: 200 });
    p.scrolled(100);
    assert_eq!(fill_of(&p, RED).unwrap().1, Rect { x: 0, y: 110, w: 80, h: 30 });
    assert_eq!(fill_of(&p, BLUE).unwrap().1, Rect { x: 0, y: 120, w: 120, h: 40 });
    assert_eq!(fill_of(&p, LIME).unwrap().1, Rect { x: 0, y: 0, w: 120, h: 200 });
    p.scrolled(200);
    assert_eq!(fill_of(&p, BLUE).unwrap().1, Rect { x: 0, y: 160, w: 120, h: 40 });
    assert_eq!(fill_of(&p, LIME).unwrap().1, Rect { x: 0, y: 0, w: 120, h: 200 });

    // Clipped content does not inflate page height.
    let p = page("<div style='width:100px;height:40px;overflow:hidden'><div style='height:500px;background:red'></div></div>");
    assert_eq!(p.height, 40);

    // Hit testing respects clips, while boxes() reports the full uncut rect.
    let (doc, p) = page_boxes("<div style='width:80px;height:30px;overflow:hidden'><a id=go href=/x style='display:block;width:150px;height:100px'>go</a></div>");
    let go = doc.find("a").unwrap();
    let body = doc.find("body").unwrap();
    assert_eq!((p.link_at(10, 10), p.link_at(100, 10), p.link_at(10, 50)), (Some(go), None, None));
    assert_eq!((p.node_at(10, 10), p.node_at(100, 10), p.node_at(10, 50)), (Some(go), Some(body), None));
    assert_eq!(p.boxes(&doc).get(&go), Some(&Rect { x: 0, y: 0, w: 150, h: 100 }));
}

#[test]
fn data_urls() {
    let parse = |u: &str| data_url(u);
    assert_eq!(parse("data:,Hello%2C%20World%21"), Some(("text/plain;charset=US-ASCII".into(), b"Hello, World!".to_vec())));
    assert_eq!(parse("DATA:text/plain;charset=utf-8,caf%C3%A9"), Some(("text/plain;charset=utf-8".into(), "café".as_bytes().to_vec())));
    assert_eq!(parse("data:image/svg+xml;utf8,%3Csvg%20width='100%'/%3E"), Some(("image/svg+xml;utf8".into(), b"<svg width='100%'/>".to_vec())));
    assert_eq!(parse("data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>"), Some(("image/svg+xml".into(), b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec())));
    assert_eq!(parse("data:image/png;BASE64, iVBOR\n\tw== "), Some(("image/png".into(), b"\x89PNG".to_vec())));
    assert_eq!(parse("data:image/png;base64,iVBORw"), Some(("image/png".into(), b"\x89PNG".to_vec())));
    assert_eq!(parse("data:image/png;base64,iVBORw%3D%3D"), Some(("image/png".into(), b"\x89PNG".to_vec())));
    assert_eq!(parse("data:image/png;base64,a+b/"), parse("data:image/png;base64,a%2Bb%2F"));
    assert_eq!(parse("data:;base64,Zg=="), Some(("text/plain;charset=US-ASCII".into(), b"f".to_vec())));
    assert_eq!(parse("data:;base64,Zm8="), Some(("text/plain;charset=US-ASCII".into(), b"fo".to_vec())));
    assert_eq!(parse("data:;base64,Zm8"), Some(("text/plain;charset=US-ASCII".into(), b"fo".to_vec())));
    assert_eq!(parse("data:;base64,Zg"), Some(("text/plain;charset=US-ASCII".into(), b"f".to_vec())));
    assert_eq!(parse("data:;base64,"), Some(("text/plain;charset=US-ASCII".into(), vec![])));
    assert_eq!(parse("data:image/png;base64;extra,abc"), Some(("image/png;base64;extra".into(), b"abc".to_vec())));
    for sample in [&b""[..], b"a", b"ab", b"abc", b"\0\xff\x80\x7f\x01"] {
        let encoded = format!("data:application/octet-stream;base64,{}", base64(sample));
        assert_eq!(parse(&encoded).map(|(_, b)| b), Some(sample.to_vec()));
    }
    for bad in [
        "",
        "data:",
        "data:image/png;base64",
        "https://example.com/",
        "data:image/png;base64,!",
        "data:image/png;base64,\0",
        "data:image/png;base64,é",
        "data:image/png;base64,%ZZ",
        "data:image/png;base64,A",
        "data:image/png;base64,A=",
        "data:image/png;base64,A==",
        "data:image/png;base64,A===",
        "data:image/png;base64,AA=",
        "data:image/png;base64,AAAA=",
        "data:image/png;base64,=",
        "data:image/png;base64,==",
        "data:image/png;base64,AA=A",
        "data:image/png;base64,AA=B",
    ] {
        assert_eq!(parse(bad), None, "{bad:?}");
    }
    // Incomplete percent escapes stay literal in non-base64 text without panicking.
    assert_eq!(parse("data:text/plain,%"), Some(("text/plain".into(), b"%".to_vec())));
    assert_eq!(parse("data:text/plain,%2"), Some(("text/plain".into(), b"%2".to_vec())));
    assert_eq!(parse("data:text/plain,%GG"), Some(("text/plain".into(), b"%GG".to_vec())));
    let huge = format!("data:text/plain,{}", "a".repeat(MAX_DATA));
    assert_eq!(parse(&huge), None);
    assert!(is_data("data:x") && is_data("DATA:x") && !is_data("dat:x") && !is_data(""));
}

#[test]
fn css_data_ground_is_kept() {
    let url = format!("data:image/png;base64,{}", "A".repeat(2500));
    let html = format!("<style>div{{background-image:url(' {url} ')}}</style><div></div>");
    let (doc, _) = page_with(&html, 400, &[]);
    let mut sheet = Sheet::default();
    sheet.add(&doc.text(doc.find("style").unwrap()), 400);
    let styles = Styles::new(&doc, &sheet, 400, 600);
    let g = styles.of(&doc, doc.find("div").unwrap()).ground.as_deref().unwrap();
    assert_eq!(&*g.address, url);
}

#[test]
fn css_data_ground_is_shared() {
    use alloc::rc::Rc;
    let url = format!("data:image/png;base64,{}", "A".repeat(1 << 20));
    let html = format!("<style>div{{background-image:url('{url}')}}</style>{}", "<div></div>".repeat(5000));
    let doc = Document::parse(&html);
    let mut sheet = Sheet::default();
    sheet.add(&doc.text(doc.find("style").unwrap()), 400);
    let styles = Styles::new(&doc, &sheet, 400, 600);
    let divs: Vec<usize> = (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "div").collect();
    assert_eq!(divs.len(), 5000);
    let first = styles.of(&doc, divs[0]).ground.as_deref().unwrap();
    assert_eq!(&*first.address, url);
    assert!(divs.iter().all(|n| Rc::ptr_eq(&first.address, &styles.of(&doc, *n).ground.as_deref().unwrap().address)));
}

#[test]
fn css_data_unquoted_and_quoted_parens() {
    use crate::style::{Fit, Length};
    let png = "data:image/png;base64,AAAA";
    let of_sheet = |css: &str| {
        let doc = Document::parse(&format!("<style>div{{{css}}}</style><div></div>"));
        let mut sheet = Sheet::default();
        sheet.add(&doc.text(doc.find("style").unwrap()), 400);
        let styles = Styles::new(&doc, &sheet, 400, 600);
        styles.of(&doc, doc.find("div").unwrap()).ground.as_deref().cloned()
    };
    let of_inline = |css: &str| {
        let doc = Document::parse(&format!("<div style='{css}'></div>"));
        let styles = Styles::new(&doc, &Sheet::default(), 400, 600);
        styles.of(&doc, doc.find("div").unwrap()).ground.as_deref().cloned()
    };
    for of in [of_sheet, of_inline] {
        let g = of(&format!("background-image:url({png})")).unwrap();
        assert_eq!(&*g.address, png);
        let g = of(&format!("background:url({png}) no-repeat center/cover")).unwrap();
        assert_eq!((&*g.address, g.fit, g.repeat), (png, Fit::Cover, [false; 2]));
        assert_eq!(g.at[0], Length::Is { px: 0, percent: 50.0 });
    }
    let svg = "data:image/svg+xml,<svg transform='rotate(45)'><path d='M0 0)),'/></svg>";
    let g = of_sheet(&format!("background-image:linear-gradient(red,blue),url(\"{svg}\")")).unwrap();
    assert_eq!(&*g.address, svg);
    // Repeated inline styles share one copy too.
    let repeated = format!("<div style=\"background-image:url('data:image/png;base64,{0}')\"></div><div style=\"background-image:url('data:image/png;base64,{0}')\"></div>", "A".repeat(2500));
    let doc = Document::parse(&repeated);
    let styles = Styles::new(&doc, &Sheet::default(), 400, 600);
    let divs: Vec<usize> = (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "div").collect();
    assert!(alloc::rc::Rc::ptr_eq(&styles.of(&doc, divs[0]).ground.as_deref().unwrap().address, &styles.of(&doc, divs[1]).ground.as_deref().unwrap().address));
}
