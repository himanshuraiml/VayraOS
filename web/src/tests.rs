extern crate std;
use super::*;
use crate::css::Sheet;
use crate::layout::{plain, Rect};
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
        ("variables", format!("<style>:root{{{}}}p{{color:var(--x29)}}</style><p>x",
            (0..30).map(|i| format!("--x{}:var(--x{i}) var(--x{i});", i + 1)).collect::<String>())),
        ("counting", format!("<style>u:nth-child(odd){{color:red}}</style>{}", many("<u></u>", 50_000))),
        ("rules", format!("<style>{}</style>{}", many("p{color:red}", 20_000), many("<p>x", 200))),
        ("fields", format!("<form>{}", many("<input name=a>", 30_000))),
        ("inline boxes", many("<b style='padding:1px;border:1px solid'>x", 3_000)),
        ("high", many("<p style='height:99999999px;margin:99999999px'>x", 50_000)),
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
    assert_eq!(doc.submit(go, &|_| None).unwrap().address, "/find?q=a+b&h=%C3%A9&s=1&go=Go");
    let q = doc.find("input").unwrap();
    let (c, s) = (find(&doc, "checkbox"), doc.find("select").unwrap());
    assert!(doc.press(c) && doc.press(s) && !doc.press(q));
    assert_eq!(doc.submit(q, &|n| (n == q).then(|| "x&y".to_string())).unwrap().address, "/find?q=x%26y&h=%C3%A9&c=on&s=Two&go=Go");
    assert!(doc.submit(doc.find("button").unwrap(), &|_| None).is_err());
    let send = |html: &str| {
        let doc = Document::parse(html);
        doc.submit(find(&doc, "submit"), &|_| None).unwrap()
    };
    let sent = |address: &str, kind: &str, data: &str| Submission { address: address.into(), post: Some((kind.into(), data.into())) };
    let usual = "application/x-www-form-urlencoded";
    let login = "<form id=f method=POST action='/in?a=1#x'><input name=user value=me><input type=password name=pw value='a&b'><textarea name=t>1\n2</textarea></form>";
    assert_eq!(send(&(login.to_string() + "<input type=submit form=f>")), sent("/in?a=1", usual, "user=me&pw=a%26b&t=1%0D%0A2"));
    assert_eq!(send("<form><input name=q value=1><button type=submit formmethod=post formaction=/x>"), sent("/x", usual, "q=1"));
    assert_eq!(send("<form method=post enctype=multipart/form-data><input name='a\"' value='----VayraOSForm'><input type=submit>"),
        sent("", "multipart/form-data; boundary=----VayraOSForm1",
            "------VayraOSForm1\r\nContent-Disposition: form-data; name=\"a%22\"\r\n\r\n----VayraOSForm\r\n------VayraOSForm1--\r\n"));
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
    let p = layout_with(&doc, &Styles::new(&doc, &sheet, 400, 600), &BTreeMap::new(), &Even, 400, true);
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
