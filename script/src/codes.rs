//! The numbers of what `dom.js` asks and is told.

pub mod ask {
    /// HTML to the text of a document (see `vayra_web`).
    pub const PARSE: i32 = 1;
    /// Such a text: the page as it is now.
    pub const SHOW: i32 = 2;
    /// An address, and `1` if it takes the place of this one, `2` for a tab of its own.
    pub const OPEN: i32 = 3;
    pub const COOKIES: i32 = 4;
    pub const SET_COOKIE: i32 = 5;
    /// Number, method, address, credentials, count of headers, headers, `t` for text or `b`
    /// for bytes (a character for each), data.
    pub const FETCH: i32 = 6;
    /// The text of a script; waits for it.
    pub const SCRIPT: i32 = 7;
    /// A script that will soon be asked for.
    pub const WANT: i32 = 8;
    /// Form and button.
    pub const SUBMIT: i32 = 9;
    /// The address changes, but the page stays: address, number, whether it takes the
    /// place of the last one.
    pub const STEP: i32 = 10;
    /// So many pages forward, or back if negative.
    pub const GO: i32 = 11;
    /// To an element, or so far down.
    pub const SCROLL: i32 = 12;
    pub const LOG: i32 = 13;
    /// For the user.
    pub const SAY: i32 = 14;
    /// So many random bytes, as hexadecimal numbers.
    pub const RANDOM: i32 = 15;
    /// All that the page wants to keep: names and values.
    pub const STORE: i32 = 16;
    /// A piece of the text that ends with the next `SHOW`.
    pub const PART: i32 = 18;
    /// Short names for modules: names and addresses.
    pub const NAMES: i32 = 17;
    /// Whether the policy of the page allows something: what, then an address or a text, a
    /// nonce, and `1` if a script added it. `1` if so.
    pub const ALLOWED: i32 = 19;
    /// Connections that stay open: number, then `open`, address and protocols, `text` and
    /// a text, `data` and bytes (a character for each), or `close`, code and reason.
    pub const SOCKET: i32 = 20;
    /// What is to be drawn on pictures (see `vayra_picture::canvas`), and questions about them.
    /// Some are only for `webscript`: `show` for the page (number, element, `1` for all of it),
    /// `png` and `decode`.
    pub const DRAW: i32 = 21;
    pub const BOARD: i32 = 22;
    /// Waits for the answer to a `FETCH` with this number.
    pub const WAIT: i32 = 23;
    /// Sound: element, then `load`, an address and perhaps the bytes themselves (a character
    /// for each), `play`, `pause`, `seek` and milliseconds, or `volume` and percent.
    pub const MEDIA: i32 = 24;
    /// To a page around or within this one: `parent`, `top` or an element, the origin that it
    /// must have (`*` for any), and the message.
    pub const POST: i32 = 25;
    /// From the engine: the address of a module, and its text.
    pub const RESOLVE: i32 = 100;
    pub const MODULE: i32 = 101;
}

pub mod tell {
    pub const START: i32 = 1;
    pub const LOADED: i32 = 2;
    /// An element, and where on the page. The answer is `1` if what usually follows is
    /// still to be done.
    pub const CLICK: i32 = 3;
    pub const INPUT: i32 = 4;
    pub const ENTER: i32 = 5;
    pub const KEY: i32 = 6;
    pub const FOCUS: i32 = 7;
    pub const CHOICE: i32 = 8;
    /// To [`super::ask::FETCH`]: number, status, content type, address, `t` or `b`, data.
    pub const ANSWER: i32 = 9;
    /// Where everything is: scroll position, size of the window, height, elements.
    pub const BOXES: i32 = 10;
    pub const SCROLLED: i32 = 11;
    pub const STEP: i32 = 12;
    /// Runs what is due. The answer is when there is more, in milliseconds.
    pub const TIMERS: i32 = 13;
    pub const NEXT: i32 = 14;
    /// Sends the page if it has changed.
    pub const FLUSH: i32 = 15;
    /// Once after START: runs the scripts of the page.
    pub const RUN: i32 = 16;
    /// The mouse is over this element, at this place; without them, over none.
    pub const MOVE: i32 = 17;
    /// About a connection: number, then `open` and protocol, `text` or `data` and what came,
    /// or `close`, code, `1` if it ended properly, and reason.
    pub const SOCKET: i32 = 18;
    /// The button of the mouse goes `down`, stays so in a `move`, or goes `up`: which, an
    /// element, and where on the page.
    pub const DRAG: i32 = 19;
    /// The Browser has what was drawn.
    pub const SEEN: i32 = 20;
    /// About sound: element, then `ready` and its length if that is known, `time`, where it is
    /// and `1` if it goes on, `ended`, `failed` and why, or `refused`: the user did nothing yet.
    /// Times are in milliseconds.
    pub const MEDIA: i32 = 21;
    /// `load` and an element: the page in it is there. Or `message`, from where (as in
    /// [`super::ask::POST`], empty if it is no neighbour), its origin, and the message.
    pub const POSTED: i32 = 22;
}
