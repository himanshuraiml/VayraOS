extern crate std;
use super::*;
use codes::{ask, tell};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use std::vec::Vec;

struct Plain {
    start: Instant,
    errors: Rc<RefCell<Vec<String>>>,
}

impl Host for Plain {
    fn ask(&mut self, what: i32, text: &str) -> Option<String> {
        (what != 7).then(|| format!("{what}:{text}"))
    }
    fn error(&mut self, text: &str) {
        self.errors.borrow_mut().push(text.into());
    }
    fn random(&mut self, to: &mut [u8]) {
        to.fill(7);
    }
    fn nanoseconds(&mut self, real: bool) -> i64 {
        if real { 1_800_000_000_000_000_000 } else { self.start.elapsed().as_nanos() as i64 }
    }
    fn zone(&mut self, _: i64) -> i32 {
        -330
    }
    fn is_late(&mut self) -> bool {
        self.start.elapsed().as_millis() > 1000
    }
}

const PLAIN: &str = "(function (ask, run) { return (what, text) => what ? String(run(text, 'page.js', false)) : ask(1, text) + ask(7, '') })\0";

fn plain() -> (Engine, Rc<RefCell<Vec<String>>>) {
    let errors = Rc::<RefCell<Vec<String>>>::default();
    let host = Plain { start: Instant::now(), errors: errors.clone() };
    (Engine::new(Box::new(host), 32 << 20, 256 << 10, PLAIN).unwrap(), errors)
}

#[test]
fn the_engine() {
    let (mut e, errors) = plain();
    assert_eq!(e.tell(0, "h\u{e9}llo").as_deref(), Some("1:h\u{e9}llonull"));
    let mut run = |text: &str| e.tell(1, text).unwrap_or_default();
    assert_eq!(run("[1.5, 2 ** 0.5, 0.1 + 0.2, 1e21, -0.25.toFixed(1), Math.hypot(3, 4)].join()"), "1.5,1.4142135623730951,0.30000000000000004,1e+21,-0.3,5");
    assert_eq!(run("JSON.stringify(JSON.parse('{\"a\": [1.25e2, \"x\", null]}'))"), "{\"a\":[125,\"x\",null]}");
    assert_eq!(run("'Straße'.toUpperCase() + /(\\d+)-(?<b>\\w)/u.exec('ab12-c').groups.b"), "STRASSEc");
    assert_eq!(run("new Date().toString()"), "Fri Jan 15 2027 13:30:00 GMT+0530");
    assert_eq!(run("class A { #x = 1; get x() { return this.#x ?? 2 } } new A().x + [...new Set([1, 1, 2])].length"), "3");
    assert!(errors.borrow().is_empty(), "{errors:?}");
}

#[test]
fn bad_scripts() {
    let (mut e, errors) = plain();
    let last = || errors.borrow().last().cloned().unwrap_or_default();
    assert_eq!(e.tell(1, "let a = ;"), None);
    assert!(last().starts_with("SyntaxError"), "{}", last());
    e.tell(1, "function f() { return f() + 1 } f()");
    assert!(last().contains("stack"), "{}", last());
    e.tell(1, "let l = []; for (;;) l.push(new Array(1e5).fill(1.5))");
    assert!(last().contains("memory"), "{}", last());
    e.tell(1, "l = 0; null.x");
    assert!(last().contains("page.js:1"), "{}", last());
    let start = Instant::now();
    e.tell(1, "try { for (;;); } catch (e) { for (;;); }");
    assert!(start.elapsed().as_millis() < 3000);
    assert!(last().contains("interrupted"), "{}", last());
    assert_eq!(e.tell(0, "still there").as_deref(), Some("1:still therenull"));
}

/// They have no form, but a width.
struct Letters;

impl vayra_picture::canvas::Letters for Letters {
    fn text(&mut self, text: &str, _: &vayra_picture::canvas::Font, _: &mut dyn FnMut(vayra_picture::canvas::Piece)) -> f32 {
        text.chars().count() as f32 / 2.0
    }
}

/// What a Browser would do, as far as it is needed here.
#[derive(Default)]
struct World {
    log: Vec<String>,
    asked: Vec<(i32, String)>,
    page: String,
    cookies: String,
    names: Names,
    part: String,
    files: Vec<(&'static str, &'static str)>,
    boards: vayra_picture::canvas::Boards,
    /// Beginnings of what the policy refuses.
    refused: Vec<&'static str>,
}

struct Tab(Rc<RefCell<World>>, Instant);

impl Host for Tab {
    fn ask(&mut self, what: i32, text: &str) -> Option<String> {
        let mut w = self.0.borrow_mut();
        let file = |address: &str| w.files.iter().find(|f| f.0 == address).map(|f| f.1.to_string());
        match what {
            ask::PARSE => return Some(vayra_web::Document::parse_with_comments(text).to_records()),
            ask::PART => w.part.push_str(text),
            ask::SHOW => w.page = core::mem::take(&mut w.part) + text,
            ask::COOKIES => return Some(w.cookies.clone()),
            ask::SET_COOKIE => w.cookies = text.into(),
            ask::SCRIPT | ask::MODULE => return file(text),
            ask::NAMES => w.names = Names::new(text),
            ask::RESOLVE => return text.split_once('\0').and_then(|(_, name)| w.names.find(name)).or_else(|| text.split_once('\0').map(|(_, name)| format!("https://a.com/{}", name.trim_start_matches("./")))),
            ask::LOG => w.log.push(text.into()),
            ask::ALLOWED => {
                let refused = w.refused.iter().any(|r| text.replace('\0', "|").starts_with(r));
                return Some(String::from(if refused || text == "any" && !w.refused.is_empty() { "0" } else { "1" }));
            }
            ask::RANDOM => return Some("5a".repeat(text.parse().unwrap())),
            ask::DRAW => w.boards.draw(text, &mut Letters, &mut || false),
            ask::BOARD => return match text.split('\0').collect::<Vec<_>>()[..] {
                ["show", ..] => {
                    w.asked.push((what, text.replace('\0', "|")));
                    None
                }
                ["png", _] => Some("\u{89}PNG".into()),
                ["decode", id, _] => {
                    let fits = w.boards.set(id.parse().unwrap(), vayra_picture::Picture { pixels: alloc::vec![0xFF01_0203; 6], w: 3, h: 2 });
                    fits.then(|| "3 2".into())
                }
                _ => w.boards.answer(text, &mut Letters),
            },
            _ => w.asked.push((what, text.replace('\0', "|"))),
        }
        None
    }
    fn error(&mut self, text: &str) {
        self.0.borrow_mut().log.push(format!("!! {text}"));
    }
    fn random(&mut self, to: &mut [u8]) {
        to.fill(7);
    }
    fn nanoseconds(&mut self, _: bool) -> i64 {
        self.1.elapsed().as_nanos() as i64
    }
    fn zone(&mut self, _: i64) -> i32 {
        0
    }
    fn is_late(&mut self) -> bool {
        self.1.elapsed().as_secs() > 20
    }
}

struct Page {
    engine: Engine,
    world: Rc<RefCell<World>>,
}

impl Page {
    fn with(html: &str, files: &[(&'static str, &'static str)]) -> Self {
        Self::in_world(html, World { files: files.to_vec(), ..World::default() })
    }

    fn in_world(html: &str, world: World) -> Self {
        let world = Rc::new(RefCell::new(world));
        let engine = Engine::new(Box::new(Tab(world.clone(), Instant::now())), 32 << 20, 256 << 10, DOM);
        let mut page = Self { engine: engine.unwrap_or_else(|| panic!("{:?}", world.borrow().log)), world };
        let doc = vayra_web::Document::parse_with_comments(html).to_records();
        page.tell(tell::START, &format!("https://a.com/dir/page?q=1\01000\0600\00\01\0old\0kept\0{doc}"));
        page.tell(tell::RUN, "");
        page
    }

    fn new(html: &str) -> Self {
        Self::with(html, &[])
    }

    fn tell(&mut self, what: i32, text: &str) -> String {
        let answer = self.engine.tell(what, text).unwrap_or_default();
        self.engine.tell(tell::FLUSH, "");
        answer
    }

    /// Lets time go by.
    fn wait(&mut self) {
        for _ in 0..100 {
            let next = self.tell(tell::TIMERS, "");
            let Ok(ms) = next.parse::<u64>() else { break };
            std::thread::sleep(std::time::Duration::from_millis(ms.min(50)));
        }
    }

    fn doc(&self) -> (vayra_web::Document, Vec<u32>) {
        vayra_web::Document::from_records(&self.world.borrow().page).unwrap()
    }

    /// The text of the body, without that of scripts.
    fn text(&self) -> String {
        let (doc, _) = self.doc();
        let shown = |n: &usize| doc.is_text(*n) && doc.tag(doc.nodes[*n].parent) != "script" && doc.is_inside(*n, "body").is_some();
        (0..doc.nodes.len()).filter(shown).map(|n| doc.nodes[n].text.as_str()).collect()
    }

    fn key(&self, id: &str) -> u32 {
        let (doc, keys) = self.doc();
        keys[(0..keys.len()).find(|n| doc.attr(*n, "id") == Some(id)).unwrap_or_else(|| panic!("no {id}"))]
    }

    fn click(&mut self, id: &str) -> String {
        let key = self.key(id);
        self.tell(tell::CLICK, &format!("{key}\05\06"))
    }

    fn log(&self) -> String {
        self.world.borrow().log.join("\n")
    }

    fn asked(&self, what: i32) -> Vec<String> {
        self.world.borrow().asked.iter().filter(|a| a.0 == what).map(|a| a.1.clone()).collect()
    }
}

/// What a script says with `console.log`, one line for each time.
fn says(html: &str, script: &str) -> String {
    let mut p = Page::new(&format!("{html}<script>{script}</script>"));
    p.wait();
    p.log()
}

#[test]
fn changing_the_page() {
    let p = Page::new("<h1 id=t>Old</h1><ul id=l></ul><noscript>No scripts</noscript><script>
        document.getElementById('t').textContent = 'New';
        for (const w of ['a', 'b']) { const li = document.createElement('li'); li.className = 'x ' + w; li.append(w, ' ', document.createTextNode('!')); l0.appendChild(li); }
        </script>");
    assert!(p.log().contains("l0 is not defined"), "{}", p.log());
    assert_eq!(p.text(), "New");
    let p = Page::new("<div id=a><p>1</p></div><script>
        a = document.querySelector('#a'); a.innerHTML += '<p class=\"k\">2 &amp; <b>3</b></p>'; a.lastChild.style.fontWeight = 'bold'; a.lastChild.style.setProperty('color', 'red');
        a.insertAdjacentHTML('beforebegin', '<i>before</i>'); a.dataset.fooBar = 'z'; a.classList.add('m', 'n'); a.classList.toggle('m');
        document.title = 'T'; console.log(document.body.innerHTML.split('<script>')[0]);
        </script>");
    assert_eq!(p.log(), "<i>before</i><div id=\"a\" data-foo-bar=\"z\" class=\"n\"><p>1</p><p class=\"k\" style=\"font-weight: bold; color: red;\">2 &amp; <b>3</b></p></div>");
    assert_eq!(p.doc().0.title(), "T");
}

#[test]
fn selectors() {
    let html = "<div class='a b' id=d><p>1<p class=x>2<p data-k='v w'>3<span>4</span></div><form><input name=q checked type=checkbox disabled><a href=/x>l</a></form>";
    let count = |s: &str| says(html, &format!("console.log(document.querySelectorAll({s:?}).length)"));
    for (s, n) in [
        ("p", 3), ("div > p", 3), ("div p.x", 1), (".a.b p", 3), ("p + p", 2), ("p ~ p", 2), ("p:first-child", 1), ("p:nth-child(2n+1)", 2), ("p:last-of-type span", 1),
        ("[data-k~=w]", 1), ("[data-k='v w'], .x", 2), ("p:not(.x)", 2), ("div:has(span)", 1), ("p:has(> span)", 1), ("input:checked:disabled", 1), ("a[href^='/']", 1), ("body *", 9), (":is(p, a)", 4), ("#d span", 1),
    ] {
        assert_eq!(count(s), n.to_string(), "{s}");
    }
    assert!(count("p[").contains("SyntaxError"));
    assert_eq!(says(html, "s = document.querySelector('span'); console.log(s.closest('.a').id, s.matches('p span'), s.closest('form'))"), "d true null");
}

#[test]
fn clicks() {
    let mut p = Page::new("<div id=o><button id=b type=button onclick='this.textContent = ++n'><b id=in>0</b></button></div><a id=l href=/next>go</a><a id=no href=/no onclick='return false'>no</a>
        <input type=checkbox id=c><label id=la for=c>x</label><script>n = 0;
        o = document.getElementById('o'); o.addEventListener('click', (e) => console.log(e.type, e.target.id, e.currentTarget.id, e.eventPhase));
        o.addEventListener('click', (e) => console.log('first', e.target.id), true);
        document.addEventListener('click', (e) => { if (e.target.closest('#no')) console.log('document', e.defaultPrevented) });
        document.getElementById('c').addEventListener('change', (e) => console.log('checked', e.target.checked));</script>");
    assert_eq!(p.click("in"), "1");
    assert_eq!(p.log(), "first in\nclick in o 3");
    assert!(p.text().starts_with('1'));
    assert_eq!((p.click("l"), p.click("no")), ("1".into(), "0".into()));
    assert!(p.log().ends_with("document true"));
    assert_eq!(p.click("c"), "0");
    let checked = |p: &Page| { let (d, _) = p.doc(); let n = (0..d.nodes.len()).find(|n| d.attr(*n, "id") == Some("c")).unwrap(); d.attr(n, "checked").is_some() };
    assert!(checked(&p) && p.log().ends_with("checked true"));
    p.click("la");
    assert!(!checked(&p) && p.log().ends_with("checked false"));
}

#[test]
fn forms() {
    let mut p = Page::new("<form id=f action=/send><input id=q name=q required><select id=s name=s><option value=1>a<option id=two value=2>b</select><button id=go>Go</button></form><p id=out></p><script>
        f = document.getElementById('f'); q = document.getElementById('q'); s = document.getElementById('s');
        q.oninput = (e) => { document.getElementById('out').textContent = q.value.toUpperCase() + e.data };
        s.onchange = () => console.log('chosen', s.value, s.selectedIndex);
        f.addEventListener('submit', (e) => { console.log('submit', new URLSearchParams(new FormData(f, e.submitter)).toString()); if (q.value === 'ab') e.preventDefault() });</script>");
    assert_eq!(p.click("go"), "0");
    assert_eq!(p.asked(ask::SAY), ["Please fill in this field"]);
    let q = p.key("q");
    p.tell(tell::INPUT, &format!("{q}\0a"));
    p.tell(tell::INPUT, &format!("{q}\0ab"));
    assert!(p.text().ends_with("ABb"), "{}", p.text());
    assert_eq!(p.tell(tell::ENTER, &q.to_string()), "0");
    p.tell(tell::INPUT, &format!("{q}\0ab c"));
    p.tell(tell::CHOICE, &format!("{}\01", p.key("two")));
    assert_eq!(p.click("go"), "1");
    assert_eq!(p.log(), "submit q=ab&s=1\nchosen 2 1\nsubmit q=ab+c&s=2");
}

#[test]
fn time_and_promises() {
    let script = "console.log(1); setTimeout(() => console.log(6), 5); setTimeout((a) => console.log(5, a), 0, 'x'); Promise.resolve().then(() => console.log(3)); queueMicrotask(() => console.log(4));
        n = 0; t = setInterval(() => { if (++n === 3) { clearInterval(t); console.log('three') } }, 5); console.log(2); requestAnimationFrame((t) => console.log(typeof t));
        (async () => { await new Promise((f) => setTimeout(f, 40)); console.log('late'); throw new Error('oops') })()";
    let log = says("", script);
    assert!(log.starts_with("1\n2\n3\n4\n5 x\n6\nthree\nnumber\nlate\n!! Error: oops"), "{log}");
}

#[test]
fn addresses() {
    let log = says("", "u = new URL('../x/./y?a=1&b=%20c#h', 'https://U@Ex.com:443/p/q/r'); console.log(u.href, u.host, u.pathname, u.searchParams.get('b') === ' c', u.hash);
        u.searchParams.set('a', 'ü &'); console.log(u.search); console.log(new URL('//b.org', location).href, new URL('?z', location).href, location.pathname, document.URL);
        console.log(URL.canParse('nope'), URL.canParse('mailto:a@b'), new URLSearchParams({ a: 1, b: 'x y' }).toString()); history.pushState({ a: 1 }, '', '/new'); console.log(location.href, history.state.a);
        try { history.pushState(0, '', 'https://evil.com/') } catch (e) { console.log(e.name) } location.href = 'other';");
    assert_eq!(log, "https://U@ex.com/p/x/y?a=1&b=%20c#h ex.com /p/x/y true #h\n?a=%C3%BC+%26&b=+c\nhttps://b.org/ https://a.com/dir/page?z /dir/page https://a.com/dir/page?q=1\nfalse true a=1&b=x+y\nhttps://a.com/new 1\nSecurityError");
}

#[test]
fn loading() {
    let mut p = Page::with(
        "<script src=/one.js></script><script type=module>import { two } from './two.js'; console.log(two, import.meta.url)</script><script defer src=three.js></script><script src=/gone.js onerror='console.log(\"gone\")'></script>
        <script>fetch('/api', { method: 'POST', headers: { 'X-A': 'b' }, body: JSON.stringify({ a: 1 }) }).then((r) => r.json()).then((j) => console.log(j.ok, 'json'), (e) => console.log(e.name));
        x = new XMLHttpRequest(); x.open('GET', 'data'); x.onload = () => console.log(x.status, x.responseText); x.send();
        s = document.createElement('script'); s.src = '/one.js'; s.onload = () => console.log('loaded'); document.head.appendChild(s)</script>",
        &[("https://a.com/one.js", "console.log('one', document.currentScript?.src)"), ("https://a.com/two.js", "export const two = 2"), ("https://a.com/dir/three.js", "console.log('three')")],
    );
    assert_eq!(p.asked(ask::FETCH), ["1|POST|https://a.com/api|same-origin|2|x-a|b|content-type|text/plain;charset=UTF-8|t|{\"a\":1}", "2|GET|https://a.com/dir/data|same-origin|0|t|"]);
    p.tell(tell::ANSWER, "1\0200\0application/json\0https://a.com/api\0t\0{\"ok\": true}");
    p.tell(tell::ANSWER, "2\0404\0text/plain\0https://a.com/dir/data\0t\0no");
    p.wait();
    let log = p.log();
    for line in ["one https://a.com/one.js", "2 https://a.com/dir/page?q=1", "three", "gone", "true json", "404 no", "loaded"] {
        assert!(log.contains(line), "{line} in {log}");
    }
}

#[test]
fn more_of_the_window() {
    let log = says("<my-box a=1><b>in</b></my-box>", "class B extends HTMLElement { static observedAttributes = ['a']; constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<i>shadow</i> <slot></slot>' }
        connectedCallback() { console.log('connected', this.getAttribute('a')) } attributeChangedCallback(n, o, v) { console.log(n, o, v) } } customElements.define('my-box', B); document.querySelector('my-box').setAttribute('a', 2);
        new MutationObserver((r) => console.log(r.length, r[0].type, r[0].addedNodes.length)).observe(document.body, { childList: true }); document.body.append('x', 'y');
        console.log(btoa('hi!'), atob('aGkh'), new TextDecoder().decode(new TextEncoder().encode('é€😀')), localStorage.getItem('old')); localStorage.x = 5; console.log(localStorage.length, structuredClone({ a: [1, new Date(0)] }).a[1].getTime());
        document.cookie = 'a=b'; console.log(document.cookie, crypto.randomUUID(), matchMedia('(min-width: 600px)').matches, getComputedStyle(document.body).display);
        c = new MessageChannel(); c.port1.onmessage = (e) => console.log('port', e.data); c.port2.postMessage(7); console.log(document.body instanceof HTMLBodyElement, document.querySelector('b') instanceof Element)");
    assert_eq!(log, "a null 1\nconnected 1\na 1 2\naGkh hi! é€😀 kept\n2 0\na=b 5a5a5a5a-5a5a-4a5a-9a5a-5a5a5a5a5a5a true block\ntrue true\n2 childList 1\nport 7");
    let p = Page::new("<my-box><b>in</b></my-box><script>customElements.define('my-box', class extends HTMLElement { connectedCallback() { this.attachShadow({ mode: 'open' }).innerHTML = '<i>shadow</i><slot></slot>' } })</script>");
    assert_eq!(p.text(), "shadowin");
}

#[test]
fn words_and_numbers() {
    let mut p = Page::new("<p id=p>x</p><script>
        const d = new Date(Date.UTC(2026, 11, 7, 15, 4, 5)), out = [
          (1234567.891).toLocaleString(), (0.256).toLocaleString('en', { style: 'percent' }), (-5).toLocaleString('en-US', { style: 'currency', currency: 'USD' }),
          (1234567).toLocaleString('en-IN'), new Intl.NumberFormat('en', { notation: 'compact' }).format(1530), new Intl.NumberFormat('en', { maximumSignificantDigits: 3 }).format(12.3456),
          (3).toLocaleString('de', { minimumFractionDigits: 2 }), (12345678901234567890n).toLocaleString(), (NaN).toLocaleString(), (1e21).toLocaleString(),
          d.toLocaleString(), d.toLocaleDateString('en-GB'), d.toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: 'numeric' }), d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
          new Intl.DateTimeFormat('en-US', { dateStyle: 'full', timeStyle: 'short', timeZone: 'UTC' }).format(d), Intl.DateTimeFormat().resolvedOptions().timeZone,
          new Intl.PluralRules('en', { type: 'ordinal' }).select(22), new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day'), new Intl.RelativeTimeFormat().format(3, 'hours'),
          new Intl.ListFormat().format(['a', 'b', 'c']), ['b10', 'B9', 'a'].sort(new Intl.Collator('en', { numeric: true }).compare).join(' '), 'a'.localeCompare('B'),
          [...new Intl.Segmenter().segment('e\\u0301👍🏽x')].length, Intl.NumberFormat.supportedLocalesOf(['de', 'en-GB']).join(), new Date(NaN).toLocaleString(),
        ];
        console.log(out.join('|'))</script>");
    p.wait();
    assert_eq!(p.log(), "1,234,567.891|26%|-$5.00|12,34,567|1.5K|12.3|3.00|12,345,678,901,234,567,890|NaN|1,000,000,000,000,000,000,000|\
        12/7/2026, 3:04:05 PM|07/12/2026|Dec 7, 2026|03:04 PM|Monday, December 7, 2026 at 3:04 PM|UTC|two|yesterday|in 3 hours|a, b, and c|a B9 b10|-1|3|en-GB|Invalid Date");
}

#[test]
fn what_large_libraries_use() {
    let mut p = Page::with("<div id=r>a<!--x-->b<!>c</div><script type=importmap>{\"imports\": {\"lib\": \"/l.js\", \"parts/\": \"/p/\"}}</script>
        <script type=module>import { a } from 'lib'; import b from 'parts/b.js'; console.log(a + b)</script>
        <x-a id=x></x-a><script>
        console.log(document.getElementById('r').childNodes.length, document.getElementById('r').innerHTML);
        const t = document.createElement('template'); t.innerHTML = '<!><i>x</i><!---->';
        console.log(t.content.childNodes.length, t.content.firstChild.nodeType);
        const s = new CSSStyleSheet(); s.replaceSync(':host { color: red } :host(.big) b { color: blue }');
        const x = document.getElementById('x').attachShadow({ mode: 'open' }); x.innerHTML = '<b>in</b>'; x.adoptedStyleSheets = [s];
        const d = new CSSStyleSheet(); document.adoptedStyleSheets = [d]; d.insertRule('p { color: green }');
        new EventSource('/events').onclose = (e) => console.log('closed', e.code);
        </script>", &[("https://a.com/l.js", "export const a = 1"), ("https://a.com/p/b.js", "export default 2")]);
    p.wait();
    assert_eq!(p.log(), "5 a<!--x-->b<!---->c\n3 8\n3\nclosed 1006");
    assert!(p.text().contains("in"));
    let page = p.world.borrow().page.clone();
    for rule in ["x-a { color: red } x-a.big b { color: blue }", "p { color: green }"] {
        assert!(page.contains(rule), "{page}");
    }
    assert!(!page.contains("!--"));
}

#[test]
fn hostile_pages() {
    // A page can break the objects that it uses, but nothing else.
    let mut p = Page::new("<p id=p>x</p><script>Array.prototype.push = String.prototype.split = Map.prototype.get = () => { throw 1 }; Object.defineProperty(Object.prototype, 'get', { value: 1 })</script>");
    p.tell(tell::CLICK, "4\00\00");
    let mut p = Page::new("<script>for (;;) document.body.append(document.createElement('p'))</script>ok");
    assert!(!p.log().is_empty());
    p.tell(tell::TIMERS, "");
}

#[test]
fn the_mouse_moves() {
    let mut p = Page::new("<div id=a><p id=b>1<p id=c>2</div><div id=d>3</div><script>
        for (const t of ['mouseover', 'mouseout', 'mousemove']) document.addEventListener(t, (e) => console.log(t.slice(5), e.target.id, e.relatedTarget?.id));
        for (const id of ['a', 'b']) for (const t of ['mouseenter', 'mouseleave']) document.getElementById(id).addEventListener(t, (e) => console.log(t.slice(5), e.target.id, e.clientX));
        document.getElementById('d').onpointerenter = () => console.log('pointer', document.querySelectorAll(':hover').length);</script>");
    let mut go = |id: &str| {
        let key = p.key(id);
        p.tell(tell::MOVE, &format!("{key}\05\06"));
        core::mem::take(&mut p.world.borrow_mut().log).join(", ")
    };
    assert_eq!(go("b"), "over b undefined, enter a 5, enter b 5, move b undefined");
    assert_eq!(go("b"), "move b undefined");
    assert_eq!(go("c"), "out b c, leave b 5, over c b, move c undefined");
    assert_eq!(go("d"), "out c d, leave a 5, over d c, pointer 3, move d undefined");
    p.tell(tell::MOVE, "");
    assert_eq!(p.log(), "out d undefined");
}

#[test]
fn what_the_page_forbids() {
    let html = "<script>console.log('inline')</script><script nonce=n>console.log('nonce');
        for (const f of [() => eval('1'), () => new Function('1'), () => (async () => {}).constructor('1'), () => (() => {}).constructor('1')]) try { console.log(f()) } catch (e) { console.log(e.name) }
        setTimeout('console.log(\"text\")', 0); const s = document.createElement('script'); s.src = '/one.js'; s.onerror = () => console.log('error'); document.head.append(s); console.log(document.links[1].href);</script>
        <script src=/one.js></script><base href=https://evil.com/><button id=b onclick='console.log(1)'>x</button><a id=l href='javascript:console.log(2)'>y</a><a id=x href=/x>z</a>";
    let refused = Vec::from(["text|console.log('inline')", "eval", "handler", "script|https://a.com/one.js", "base"]);
    let mut p = Page::in_world(html, World { files: Vec::from([("https://a.com/one.js", "console.log('one')")]), refused, ..World::default() });
    p.wait();
    p.click("b");
    p.click("l");
    let log: Vec<String> = p.world.borrow().log.iter().filter(|l| !l.starts_with("refused")).cloned().collect();
    assert_eq!(log, ["nonce", "EvalError", "EvalError", "EvalError", "EvalError", "https://a.com/x", "error"]);
    assert!(p.asked(ask::WANT).is_empty());
    // What the page writes is part of the page, not something that a trusted script added.
    let refused = Vec::from(["script|https://a.com/one.js||0"]);
    let html = "<script>document.write('<script src=/one.js></' + 'script>'); const s = document.createElement('script'); s.src = '/one.js?2'; document.head.append(s)</script>";
    assert_eq!(Page::in_world(html, World { refused, ..World::default() }).asked(ask::WANT), ["https://a.com/one.js?2"]);
}

#[test]
fn bytes_of_any_kind() {
    let mut p = Page::new("<script>const hex = (b) => [...new Uint8Array(b)].map((b) => b.toString(16).padStart(2, 0)).join('');
        const d = new Uint8Array([0, 128, 255, 65]);
        fetch('/b', { method: 'POST', body: d }).then(async (r) => { const c = r.clone(); console.log(hex(await r.arrayBuffer()), (await c.blob()).size) });
        const f = new FormData(); f.append('a', 'x'); f.append('b', new File([d, 'é'], 'n.bin')); fetch('/f', { method: 'POST', body: f });
        const x = new XMLHttpRequest(); x.open('GET', '/x'); x.responseType = 'arraybuffer'; x.onload = () => console.log('xhr', hex(x.response)); x.send();
        const t = new TextDecoder(); console.log(t.decode(new Uint8Array([0xE2, 0x82]), { stream: true }) + t.decode(new Uint8Array([0xAC])), new TextDecoder('latin1').decode(d.subarray(1, 3)), hex(new TextEncoder().encode('é\\0')));
        fetch(URL.createObjectURL(new Blob([d]))).then((r) => r.arrayBuffer()).then((b) => console.log('blob', hex(b))); new Blob(['aé', d]).slice(1, 4).arrayBuffer().then((b) => console.log('part', hex(b)));</script>");
    let asked = p.asked(ask::FETCH);
    assert_eq!(asked[0], "1|POST|https://a.com/b|same-origin|0|b||\u{80}\u{ff}A");
    assert!(asked[1].contains("|b|----") && asked[1].contains("filename=\"n.bin\"") && asked[1].contains("|\u{80}\u{ff}A\u{c3}\u{a9}\r\n"), "{asked:?}");
    p.tell(tell::ANSWER, "1\0200\0x/y\0https://a.com/b\0b\0\0\u{ff}\0\0");
    p.tell(tell::ANSWER, "3\0200\0x/y\0https://a.com/x\0b\0\u{80}\0");
    p.wait();
    assert_eq!(p.log(), "€ \u{80}\u{ff} c3a900\npart c3a900\nblob 0080ff41\n00ff0000 4\nxhr 8000");
}

#[test]
fn connections_that_stay_open() {
    let mut p = Page::new("<script>const s = new WebSocket('/live?x', ['a', 'b']); s.binaryType = 'arraybuffer'; try { s.send('') } catch (e) { console.log(e.name) }
        s.onopen = () => { console.log('open', s.protocol, s.readyState); s.send('hé\\0'); s.send(new Uint8Array([0, 200])) };
        s.onmessage = (e) => console.log(typeof e.data === 'string' ? e.data.length : [...new Uint8Array(e.data)], e.origin);
        s.onerror = () => console.log('error'); s.onclose = (e) => console.log('close', e.code, e.reason, e.wasClean, s.readyState);
        for (const bad of ['ftp://a', '/x#y', 'http://']) try { new WebSocket(bad) } catch (e) { console.log(bad, e.name) }
        const t = new WebSocket('ws://b.com/'); t.close(3001, 'done'); try { t.close(1) } catch (e) { console.log(e.name) } t.onclose = (e) => console.log('t', e.code);</script>");
    p.tell(tell::SOCKET, "1\0open\0b");
    p.tell(tell::SOCKET, "1\0text\0a\0b");
    p.tell(tell::SOCKET, "1\0data\0\0\u{ff}");
    p.tell(tell::SOCKET, "1\0close\04000\01\0bye");
    p.tell(tell::SOCKET, "2\0close\01006\00\0");
    p.tell(tell::SOCKET, "1\0text\0late");
    assert_eq!(p.asked(ask::SOCKET), ["1|open|wss://a.com/live?x|a, b", "2|open|ws://b.com/|", "2|close|3001|done", "1|text|hé|", "1|data||\u{c8}"]);
    assert_eq!(p.log(), "InvalidStateError\nftp://a SyntaxError\n/x#y SyntaxError\nhttp:// SyntaxError\nInvalidAccessError\nopen b 1\n3 wss://a.com\n[0,255] wss://a.com\nclose 4000 bye true 3\nt 1006");
}

#[test]
fn canvas() {
    let html = "<canvas id=c width=20 height=10></canvas>";
    let with = |s: &str| says(html, &format!("const c = document.querySelector('canvas'), x = c.getContext('2d'); const at = (a, b) => [...x.getImageData(a, b, 1, 1).data].join(); {s}"));
    assert_eq!(with("x.fillStyle = 'red'; x.fillRect(1, 1, 2, 2); console.log(at(1, 1), at(0, 0), x.fillStyle, x.canvas === c, c.getContext('2d') === x, c.getContext('webgl'))"), "255,0,0,255 0,0,0,0 #ff0000 true true null");
    assert_eq!(with("x.fillStyle = 'nonsense'; x.lineWidth = -1; x.font = 'x'; x.globalAlpha = 2; console.log(x.fillStyle, x.lineWidth, x.font, x.globalAlpha)"), "#000000 1 10px sans-serif 1");
    assert_eq!(with("x.translate(5, 5); x.save(); x.scale(2, 2); x.fillRect(0, 0, 1, 1); x.restore(); x.fillRect(4, 0, 1, 1); console.log(at(6, 6), at(7, 7), at(9, 5), at(10, 5), x.getTransform().e)"), "0,0,0,255 0,0,0,0 0,0,0,255 0,0,0,0 5");
    assert_eq!(with("const p = new Path2D(); p.roundRect(0, 0, 10, 10, 5); x.fill(p); console.log(at(0, 0), at(5, 5), at(8, 5), x.isPointInPath(p, 5, 5), x.isPointInPath(p, 0.2, 0.2), x.isPointInPath(5, 5))"), "0,0,0,0 0,0,0,255 0,0,0,255 true false false");
    assert_eq!(with("const p = new Path2D('M0 0h4v4z'), q = new Path2D(); q.addPath(p, new DOMMatrix().translate(10, 0)); x.fill(q); x.fillRect(0, 9, 1, 1); console.log(at(13, 1), at(3, 1), at(0, 9))"), "0,0,0,255 0,0,0,0 0,0,0,255");
    assert_eq!(with("const d = x.createImageData(2, 1); d.data.set([1, 2, 3, 255, 4, 5, 6, 128]); x.putImageData(d, 3, 4); console.log(at(3, 4), at(4, 4), at(5, 4), d.data.length)"), "1,2,3,255 4,5,6,128 0,0,0,0 8");
    assert_eq!(with("const o = new OffscreenCanvas(4, 4), y = o.getContext('2d'); y.fillStyle = '#00f'; y.fillRect(0, 0, 4, 4); x.drawImage(o, 2, 2); o.width = 4; console.log(at(2, 2), at(6, 2), y.getImageData(0, 0, 1, 1).data[3])"), "0,0,255,255 0,0,0,0 0");
    assert_eq!(with("const g = x.createLinearGradient(0, 0, 20, 0); g.addColorStop(0, 'red'); g.addColorStop(1, 'red'); x.fillStyle = g; x.fillRect(0, 0, 20, 10); console.log(at(9, 9), x.fillStyle === g); try { g.addColorStop(2, 'red') } catch (e) { console.log(e.name) }"), "255,0,0,255 true\nIndexSizeError");
    assert_eq!(with("x.font = 'bold 20px Arial'; const m = x.measureText('abcd'); console.log(m.width, x.font); c.width = 30; console.log(x.font, at(0, 0), c.width)"), "40 bold 20px Arial\n10px sans-serif 0,0,0,0 30");
    assert_eq!(with("console.log(c.toDataURL()); c.toBlob((b) => console.log(b.size, b.type)); c.width = 0; console.log(c.toDataURL())"), "data:image/png;base64,iVBORw==\ndata:,\n4 image/png");
    assert_eq!(with("const i = new Image(); i.onload = () => { x.drawImage(i, 0, 0); console.log(i.naturalWidth, i.height, at(2, 1), at(3, 1)) }; i.src = 'data:image/png;base64,abcd'; console.log(i.complete)"), "false\n3 2 1,2,3,255 0,0,0,0");
    assert_eq!(with("createImageBitmap(new Blob(['x'])).then((b) => { x.drawImage(b, 1, 1); console.log(b.width, at(1, 1)); x.fillStyle = x.createPattern(b, 'repeat'); x.fillRect(0, 0, 20, 10); console.log(at(19, 9)) })"), "3 1,2,3,255\n1,2,3,255");
}

#[test]
fn what_is_drawn_is_shown() {
    let mut p = Page::new("<div id=d><canvas id=c></canvas></div><script>x = c1.getContext('2d')</script><script>x = document.getElementById('c').getContext('2d'); x.fillRect(0, 0, 5, 5);
        n = 0; document.getElementById('c').onpointermove = (e) => { n++; x.fillRect(e.offsetX, 0, 1, 1); console.log(e.type, e.offsetX, e.buttons) };
        document.getElementById('c').onclick = () => { const c = document.getElementById('c'); c.remove(); setTimeout(() => document.getElementById('d').append(c), 0) }</script>");
    let key = p.key("c");
    let shown = |p: &Page| p.asked(ask::BOARD);
    assert_eq!(shown(&p), [format!("show|1|{key}|1")]);
    p.tell(tell::TIMERS, "");
    assert_eq!(shown(&p).len(), 1);
    p.tell(tell::BOXES, &format!("0\00\01000\0600\0600\0{key} 10 20 300 150"));
    p.tell(tell::DRAG, &format!("down\0{key}\011\025"));
    p.tell(tell::DRAG, &format!("move\0{key}\017\025"));
    assert_eq!(p.log().lines().last(), Some("pointermove 7 1"));
    assert_eq!(shown(&p)[1..], [format!("show|1|{key}|0")]);
    // Taken away and put back, all of it is needed again.
    p.tell(tell::DRAG, &format!("up\0{key}\017\025"));
    p.wait();
    assert_eq!(shown(&p)[2..], [format!("show|1|{key}|1")]);
}

#[test]
fn pictures_to_draw() {
    let mut p = Page::new("<canvas id=c></canvas><script>x = document.querySelector('canvas').getContext('2d'); for (const a of ['/a.png', 'https://b.com/b.png', '/no.png']) { const i = new Image();
        i.onload = () => { x.drawImage(i, 0, 0); console.log('load', a, i.naturalWidth) }; i.onerror = () => console.log('error', a); i.src = a }</script>");
    let asked = p.asked(ask::FETCH);
    assert_eq!(asked, ["1|GET|https://a.com/a.png|picture|0|t|", "2|GET|https://b.com/b.png|picture|0|t|", "3|GET|https://a.com/no.png|picture|0|t|"]);
    p.tell(tell::ANSWER, "1\0200\0image/png\0https://a.com/a.png\0b\0xyz");
    p.tell(tell::ANSWER, "2\0\0\0\0t\0");
    p.tell(tell::ANSWER, "3\0404\0text/html\0https://a.com/no.png\0t\0no");
    p.wait();
    assert_eq!(p.log(), "load /a.png 3\nThis picture is from another site that does not allow to draw it: https://b.com/b.png\nload https://b.com/b.png 1\nerror /no.png");
}

#[test]
fn sound() {
    let mut p = Page::new("<audio id=a loop><source src=x.webm type='audio/webm; codecs=opus'><source src=x.mp3 type='audio/mpeg'></audio><script>a = document.getElementById('a'); for (const t of ['playing', 'timeupdate', 'pause', 'ended', 'error', 'canplaythrough']) a.addEventListener(t, () => console.log(t, a.currentTime.toFixed(0), a.paused));
        console.log(a.paused, a.duration, a.canPlayType('audio/mpeg'), a.canPlayType('audio/ogg; codecs=opus') === ''); a.volume = 0.5; const say = (w) => (e) => console.log(w, e?.name); a.play().then(say('plays'), say('refused'));
        document.onclick = () => a.play().then(say('plays'), say('refused'));</script>");
    let key = p.key("a");
    let asked = |p: &Page| p.asked(ask::MEDIA);
    assert_eq!(asked(&p), [format!("{key}|volume|50"), format!("{key}|load|https://a.com/dir/x.mp3"), format!("{key}|volume|50"), format!("{key}|play")]);
    p.tell(tell::MEDIA, &format!("{key}\0refused"));
    assert_eq!(p.log(), "true NaN probably true\npause 0 true\nrefused NotAllowedError");
    p.click("a");
    assert_eq!(asked(&p)[4..], [format!("{key}|play")]);
    p.world.borrow_mut().log.clear();
    p.tell(tell::MEDIA, &format!("{key}\0ready\061500"));
    p.tell(tell::MEDIA, &format!("{key}\0time\00\01"));
    p.tell(tell::MEDIA, &format!("{key}\0time\03000\01"));
    assert_eq!(p.log(), "canplaythrough 0 false\nplaying 0 false\ntimeupdate 0 false\nplays undefined\ntimeupdate 3 false");
    // It begins again.
    p.tell(tell::MEDIA, &format!("{key}\0ended"));
    assert_eq!(asked(&p).last(), Some(&format!("{key}|play")));
    // The user presses its controls.
    p.world.borrow_mut().log.clear();
    p.tell(tell::MEDIA, &format!("{key}\0time\01000\01"));
    p.tell(tell::MEDIA, &format!("{key}\0time\02000\00"));
    assert_eq!(p.log(), "playing 1 false\ntimeupdate 1 false\npause 2 true");
    let mut p = Page::new("<script>s = new Audio('data:audio/wav;base64,abcd'); s.onerror = () => console.log('error', s.error.message, s.error.code); s.onloadedmetadata = () => console.log(s.duration, s.seekable.end(0))</script>");
    p.wait();
    let key = asked(&p)[0].split('|').next().unwrap().to_string();
    assert_eq!(asked(&p), [format!("{key}|load|data:audio/wav;base64,abcd|i\u{b7}\u{1d}")]);
    p.tell(tell::MEDIA, &format!("{key}\0ready\0500"));
    p.tell(tell::MEDIA, &format!("{key}\0failed\0no sound"));
    assert_eq!(p.log(), "0.5 0.5\nerror no sound 4");
}

#[test]
fn films() {
    let mut p = Page::new("<video id=v><source src=x.mp4 type='video/mp4'><source src=y.webm type='video/webm; codecs=&quot;vp9, vorbis&quot;'></video><video id=w><source src=h.webm type='video/webm; codecs=opus'><source src=h.mp4 type='video/mp4; codecs=avc1.42E01E'></video><script>
        [v, w] = document.querySelectorAll('video'); v.addEventListener('resize', () => console.log(v.videoWidth, v.videoHeight, v.duration)); v.muted = true;
        console.log(v.videoWidth, ...['video/webm', 'video/webm; codecs=\"vp8, vorbis\"', 'video/mp4; codecs=\"av01.0.05M.08, mp4a.40.2\"', 'video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"', 'video/x-matroska'].map((t) => v.canPlayType(t) || 'no')); v.play(); w.play()</script>");
    let [v, w] = ["v", "w"].map(|id| p.key(id));
    let asked = p.asked(ask::MEDIA);
    assert!(asked.contains(&format!("{v}|load|https://a.com/dir/y.webm")) && asked.contains(&format!("{w}|load|https://a.com/dir/h.mp4")), "{asked:?}");
    p.tell(tell::MEDIA, &format!("{v}\0ready\01500\0320\0180"));
    assert_eq!(p.log(), "0 maybe probably probably no no\n320 180 1.5");
}

#[test]
fn pages_within_pages() {
    let mut p = Page::new("<iframe id=f src=/in></iframe><script>f = document.getElementById('f'); f.onload = () => console.log('there');
        console.log(window.top === window, f.contentDocument, f.contentWindow === f.contentWindow, f.contentWindow.parent === window);
        try { f.contentWindow.document } catch (e) { console.log(e.name) }
        const o = { a: [1, undefined, NaN, null, 5n], m: new Map([['k', new Set([1])]]), b: new Uint16Array([1, 700]), d: new Date(5) }; o.self = o; f.contentWindow.postMessage(o, '*'); f.contentWindow.postMessage('x\\0y', 'https://b.com/z');
        try { f.contentWindow.postMessage(() => 1, '*') } catch (e) { console.log(e.name) }
        onmessage = (e) => { const d = e.data; console.log(e.origin, e.source === f.contentWindow, typeof d === 'object' ? [d.self === d, d.a.length, d.a[1], d.a[2], d.a[4], d.m.get('k').has(1), d.b[1], +d.d].join() : d) }; addEventListener('messageerror', () => console.log('broken'));</script>");
    let key = p.key("f");
    assert_eq!(p.log(), "true null true true\nSecurityError\nDataCloneError");
    let posted = p.asked(ask::POST);
    assert!(posted.len() == 2 && posted[0].starts_with(&format!("{key}|*|[")) && posted[1].starts_with(&format!("{key}|https://b.com|[")), "{posted:?}");
    p.world.borrow_mut().log.clear();
    p.tell(tell::POSTED, &format!("load\0{key}"));
    p.tell(tell::POSTED, &format!("message\0{key}\0https://b.com\0{}", posted[0].splitn(3, '|').nth(2).unwrap()));
    for strange in ["", "[]", "[[\"list\",7]]", "{", "[[\"view\",99,0]]", "[[\"object\",\"__proto__\",1],[\"is\",{}]]"] {
        p.tell(tell::POSTED, &format!("message\0\0https://b.com\0{strange}"));
    }
    let log = p.log();
    assert!(log.starts_with("there\nhttps://b.com true true,5,,NaN,5,true,700,5\nbroken\nbroken\nbroken\nbroken\nbroken\n"), "{log}");
}
