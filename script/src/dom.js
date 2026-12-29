// The page as scripts see it: a function of `ask`, `run`, `bytes` and `everything` (what
// `document.all` is) from `c/bridge.c`. Gives back the function that gets the events. Nothing here is a protection: the Browser checks what comes
// out of this program. `hasH264` and `hasH265` come from `lib.rs`. Texts with several parts have a zero character between them.
(function (ask, run, bytes, everything) {
'use strict';
const ASK = { PARSE: 1, SHOW: 2, OPEN: 3, COOKIES: 4, SET_COOKIE: 5, FETCH: 6, SCRIPT: 7, WANT: 8, SUBMIT: 9, STEP: 10,
  GO: 11, SCROLL: 12, LOG: 13, SAY: 14, RANDOM: 15, STORE: 16, NAMES: 17, PART: 18, ALLOWED: 19, SOCKET: 20, DRAW: 21, BOARD: 22, WAIT: 23, MEDIA: 24, POST: 25 };
// What the page says about itself (`Content-Security-Policy`); `policed` if it does.
let policed = false;
const allowed = (what, of = '', nonce = '', added = false) => !policed || ask(ASK.ALLOWED, join(what, of, nonce, added ? 1 : 0)) === '1' || (log('refused by the policy of the page:', what, of.slice(0, 200)), false);
const g = globalThis;
const cut = (text) => String(text).replaceAll('\0', '');
const join = (...parts) => parts.map(cut).join('\0');
const hide = (o, all) => { for (const k in all) Object.defineProperty(o, k, { value: all[k], writable: true, configurable: true, enumerable: false }); };
const now = () => performance.now();

const log = (...a) => ask(ASK.LOG, a.map((x) => {
  if (x instanceof Error) return `${x}\n${x.stack || ''}`;
  if (x === null || typeof x !== 'object') return String(x);
  try { return x instanceof Node ? x.nodeName : JSON.stringify(x).slice(0, 300); } catch { return Object.prototype.toString.call(x); }
}).join(' ').slice(0, 2000));
const fault = (e) => {
  log('error:', e);
  const event = new ErrorEvent('error', { message: String(e?.message ?? e), error: e, cancelable: true });
  if (typeof g.onerror === 'function') try { g.onerror(event.message, '', 0, 0, e); } catch { }
  try { fire(g, event); } catch { }
};

// Events.

class Event {
  constructor(type, init = {}) {
    init ??= {};
    this.type = String(type);
    this.bubbles = !!init.bubbles; this.cancelable = !!init.cancelable; this.composed = !!init.composed;
    this.defaultPrevented = false; this.isTrusted = false; this.eventPhase = 0;
    this.target = this.currentTarget = null;
    this.timeStamp = now();
    this._$stop = 0; this._$path = []; this._$passive = false;
  }
  preventDefault() { if (this.cancelable && !this._$passive) this.defaultPrevented = true; }
  stopPropagation() { this._$stop = Math.max(this._$stop, 1); }
  stopImmediatePropagation() { this._$stop = 2; }
  composedPath() { return [...this._$path]; }
  initEvent(type, bubbles, cancelable) { this.type = String(type); this.bubbles = !!bubbles; this.cancelable = !!cancelable; }
  get srcElement() { return this.target; }
  get returnValue() { return !this.defaultPrevented; }
  set returnValue(v) { if (!v) this.preventDefault(); }
  get cancelBubble() { return this._$stop > 0; }
  set cancelBubble(v) { if (v) this.stopPropagation(); }
}
Object.assign(Event, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });
Object.assign(Event.prototype, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });
/** An event with more values, which can be set when it is made. */
const eventClass = (name, base, extra) => ({ [name]: class extends base {
  constructor(type, init = {}) { super(type, init); for (const k in extra) this[k] = init?.[k] ?? extra[k]; }
} })[name];
class CustomEvent extends Event {
  constructor(type, init = {}) { super(type, init); this.detail = init?.detail ?? null; }
  initCustomEvent(type, bubbles, cancelable, detail) { this.initEvent(type, bubbles, cancelable); this.detail = detail; }
}
const UIEvent = eventClass('UIEvent', Event, { detail: 0, view: null });
const keys = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };
const MouseEvent = eventClass('MouseEvent', UIEvent, { ...keys, button: 0, buttons: 0, clientX: 0, clientY: 0, pageX: 0, pageY: 0,
  screenX: 0, screenY: 0, offsetX: 0, offsetY: 0, x: 0, y: 0, movementX: 0, movementY: 0, relatedTarget: null });
const PointerEvent = eventClass('PointerEvent', MouseEvent, { pointerId: 1, pointerType: 'mouse', isPrimary: true, width: 1, height: 1, pressure: 0 });
const KeyboardEvent = eventClass('KeyboardEvent', UIEvent, { ...keys, key: '', code: '', keyCode: 0, which: 0, charCode: 0, location: 0, repeat: false, isComposing: false });
const FocusEvent = eventClass('FocusEvent', UIEvent, { relatedTarget: null });
const InputEvent = eventClass('InputEvent', UIEvent, { data: null, inputType: '', isComposing: false });
const SubmitEvent = eventClass('SubmitEvent', Event, { submitter: null });
const ErrorEvent = eventClass('ErrorEvent', Event, { message: '', filename: '', lineno: 0, colno: 0, error: null });
const MessageEvent = eventClass('MessageEvent', Event, { data: null, origin: '', lastEventId: '', source: null, ports: [] });
const PopStateEvent = eventClass('PopStateEvent', Event, { state: null });
const HashChangeEvent = eventClass('HashChangeEvent', Event, { oldURL: '', newURL: '' });
const ProgressEvent = eventClass('ProgressEvent', Event, { lengthComputable: false, loaded: 0, total: 0 });
const StorageEvent = eventClass('StorageEvent', Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null });
const TransitionEvent = eventClass('TransitionEvent', Event, { propertyName: '', elapsedTime: 0 });
const AnimationEvent = eventClass('AnimationEvent', Event, { animationName: '', elapsedTime: 0 });

const listeners = new WeakMap();
class EventTarget {
  addEventListener(type, f, options) {
    if (f == null) return;
    const o = typeof options === 'object' && options ? options : { capture: !!options };
    if (o.signal?.aborted) return;
    let all = listeners.get(this ?? g);
    if (!all) listeners.set(this ?? g, all = new Map());
    const list = all.get(type = String(type)) ?? [];
    if (list.some((l) => l.f === f && l.capture === !!o.capture)) return;
    // A new list: an event that is on its way still uses the old one.
    all.set(type, [...list, { f, capture: !!o.capture, once: !!o.once, passive: !!o.passive, gone: false }]);
    o.signal?.addEventListener('abort', () => this.removeEventListener(type, f, o));
  }
  removeEventListener(type, f, options) {
    const capture = typeof options === 'object' && options ? !!options.capture : !!options;
    const all = listeners.get(this ?? g), list = all?.get(String(type));
    if (!list) return;
    all.set(String(type), list.filter((l) => l.f !== f || l.capture !== capture || !(l.gone = true)));
  }
  dispatchEvent(event) { return fire(this ?? g, event); }
}

/** The function in an attribute such as `onclick`, or one that was set as a property. */
const handlerOf = (target, type) => {
  const name = 'on' + type;
  if (!(target instanceof Node)) return target[name];
  const own = target._$on?.get(type);
  if (own !== undefined) return own;
  const text = target._$a?.get(name);
  if (text === undefined) return null;
  let f = null;
  if (allowed('handler', text)) try { f = run(`(function (event) { with (this.ownerDocument) { with (this) {\n${text}\n} } })`, documentUrl(), false); } catch (e) { fault(e); }
  (target._$on ??= new Map()).set(type, f);
  return f;
};

const call = (target, event, phase) => {
  event.currentTarget = target; event.eventPhase = phase;
  const go = (f, self) => {
    try {
      if (typeof f === 'function') return f.call(self, event);
      if (typeof f?.handleEvent === 'function') f.handleEvent(event);
    } catch (e) { fault(e); }
  };
  if (phase !== 1) {
    const f = handlerOf(target, event.type);
    if (typeof f === 'function' && go(f, target) === false) event.preventDefault();
  }
  for (const l of listeners.get(target)?.get(event.type) ?? []) {
    if (event._$stop === 2) break;
    if (l.gone || phase === 1 && !l.capture || phase === 3 && l.capture) continue;
    if (l.once) target.removeEventListener(event.type, l.f, l);
    event._$passive = l.passive;
    go(l.f, target);
    event._$passive = false;
  }
};

/** `false` if a listener prevented what usually follows. */
const fire = (target, event) => {
  const path = [];
  for (let n = target; n; n = n._$p ?? n._$host ?? null) path.push(n);
  if (target instanceof Node && path.at(-1) === document && event.type !== 'load') path.push(g);
  event.target = target; event._$path = path; event._$stop = 0;
  const before = g.event;
  hide(g, { event });
  for (let i = path.length - 1; i > 0 && !event._$stop; i--) call(path[i], event, 1);
  if (!event._$stop) call(target, event, 2);
  for (let i = 1; event.bubbles && i < path.length && !event._$stop; i++) call(path[i], event, 3);
  hide(g, { event: before });
  event.currentTarget = null; event.eventPhase = 0;
  return !event.defaultPrevented;
};
const send = (target, type, init, Kind = Event) => {
  const event = new Kind(type, init);
  event.isTrusted = true;
  return fire(target, event);
};

// The tree. Each node has a number (`_$k`), under which the Browser knows it.

let nextKey = 1, version = 0, dirty = false, booting = true;
const byKey = new Map();
const HTML = 'http://www.w3.org/1999/xhtml';
class NodeList extends Array {
  item(i) { return this[i] ?? null; }
  namedItem(name) { return this.find((n) => n.id === name || n.getAttribute?.('name') === name) ?? null; }
  static get [Symbol.species]() { return Array; }
}
class HTMLCollection extends NodeList { }
const listOf = (nodes, Kind = NodeList) => { const l = new Kind(); for (const n of nodes) l.push(n); return l; };

/** How many watch anything, and those that something was noted for. */
let watching = 0;
const noted = new Set();
/** `more` gives the rest of the record, if anybody wants it. */
const note = (type, target, more) => {
  version++; dirty = true;
  if (!watching) return;
  let record = null, told = null;
  // Who watches is kept at the nodes: large pages have hundreds of observers.
  for (let n = target; n; n = n._$p) {
    if (!n._$watchers) continue;
    for (const [o, options] of n._$watchers) {
      if (n !== target && !options.subtree || told?.has(o)) continue;
      if (type === 'childList' ? !options.childList : type === 'attributes' ? !(options.attributes ?? (options.attributeFilter || options.attributeOldValue)) : !options.characterData) continue;
      record ??= more();
      if (type === 'attributes' && options.attributeFilter && !options.attributeFilter.includes(record.attributeName)) continue;
      (told ??= new Set()).add(o);
      o._$records.push({ type, target, addedNodes: listOf([]), removedNodes: listOf([]), previousSibling: null, nextSibling: null, attributeName: null, attributeNamespace: null, oldValue: null, ...record });
      if (!noted.size) queueMicrotask(() => {
        const all = [...noted].sort((a, b) => a._$id - b._$id);
        noted.clear();
        for (const o of all) {
          const records = o.takeRecords();
          if (records.length) try { o._$f.call(o, records, o); } catch (e) { fault(e); }
        }
      });
      noted.add(o);
    }
  }
};
let observerId = 0;
class MutationObserver {
  constructor(f) { hide(this, { _$f: f, _$id: observerId++, _$watched: new Set(), _$records: [] }); }
  observe(node, options = {}) {
    if (!node._$watchers) hide(node, { _$watchers: new Map() });
    if (!node._$watchers.has(this)) watching++;
    node._$watchers.set(this, options);
    this._$watched.add(node);
  }
  disconnect() {
    for (const n of this._$watched) if (n._$watchers.delete(this)) watching--;
    this._$watched.clear(); this._$records.length = 0;
  }
  takeRecords() { return this._$records.splice(0); }
}

const problem = (name, text) => new DOMException(text, name);
const toNode = (x) => x instanceof Node ? x : document.createTextNode(x);
/** All below a node, in the order of the page. */
function* below(node) {
  for (const n of node._$c) { yield n; if (n._$c.length) yield* below(n); }
}
const elementsBelow = (node, fits, first) => {
  const out = [];
  const stack = [[node._$c, 0]];
  while (stack.length) {
    const top = stack[stack.length - 1];
    if (top[1] >= top[0].length) { stack.pop(); continue; }
    const n = top[0][top[1]++];
    if (n.nodeType !== 1) continue;
    if (fits(n)) { out.push(n); if (first) break; }
    if (n._$c.length) stack.push([n._$c, 0]);
  }
  return out;
};

const NOTHING = Object.freeze([]);
/** Each `<base>` there ever was. Looking for one on a large page for every address takes long. */
const bases = [];
class Node extends EventTarget {
  constructor() { super(); this._$k = nextKey++; this._$p = null; this._$c = this instanceof CharacterData ? NOTHING : []; }
  get parentNode() { return this._$p; }
  get parentElement() { return this._$p?.nodeType === 1 ? this._$p : null; }
  get childNodes() { return listOf(this._$c); }
  get firstChild() { return this._$c[0] ?? null; }
  get lastChild() { return this._$c[this._$c.length - 1] ?? null; }
  _$beside(by) { const all = this._$p?._$c; return all?.[all.indexOf(this) + by] ?? null; }
  get nextSibling() { return this._$beside(1); }
  get previousSibling() { return this._$beside(-1); }
  get ownerDocument() { return this === document ? null : document; }
  get isConnected() { let n = this; while (n._$p ?? n._$host) n = n._$p ?? n._$host; return n === document; }
  get baseURI() { return document.baseURI; }
  hasChildNodes() { return this._$c.length > 0; }
  getRootNode(options) { let n = this; while (n._$p ?? (options?.composed ? n._$host : null)) n = n._$p ?? n._$host; return n; }
  contains(other) { for (let n = other; n; n = n._$p) if (n === this) return true; return false; }
  compareDocumentPosition(other) {
    if (this === other) return 0;
    if (this.contains(other)) return 20;
    if (other.contains(this)) return 10;
    if (this.getRootNode() !== other.getRootNode()) return 37;
    for (const n of below(this.getRootNode())) if (n === this) return 4; else if (n === other) return 2;
    return 1;
  }
  isSameNode(other) { return this === other; }
  isEqualNode(other) { return !!other && this.nodeType === other.nodeType && (this.outerHTML ?? this.nodeValue) === (other.outerHTML ?? other.nodeValue); }
  normalize() { }
  _$insert(node, at) {
    if (node.contains(this)) throw problem('HierarchyRequestError', 'The new node contains the parent');
    if (node.nodeType === 11 && !node._$host) { for (const n of [...node._$c]) at = this._$insert(n, at) + 1; return at - 1; }
    if (node._$p) {
      const from = node._$p._$c.indexOf(node);
      if (node._$p === this && from < at) at--;
      detach(node);
    }
    this._$c.splice(at, 0, node);
    node._$p = this;
    note('childList', this, () => ({ addedNodes: listOf([node]), previousSibling: this._$c[at - 1] ?? null, nextSibling: this._$c[at + 1] ?? null }));
    if (!booting && this.isConnected) arrived(node);
    return at;
  }
  appendChild(node) {
    if (!(node instanceof Node)) throw new TypeError('This is not a node');
    this._$insert(node, this._$c.length);
    return node;
  }
  insertBefore(node, before) {
    if (!(node instanceof Node)) throw new TypeError('This is not a node');
    const at = before ? this._$c.indexOf(before) : this._$c.length;
    if (at < 0) throw problem('NotFoundError', 'The place to insert is not in this node');
    if (node !== before) this._$insert(node, at);
    return node;
  }
  removeChild(node) {
    if (node?._$p !== this) throw problem('NotFoundError', 'The node to remove is not in this node');
    detach(node);
    return node;
  }
  replaceChild(node, old) {
    if (old?._$p !== this) throw problem('NotFoundError', 'The node to replace is not in this node');
    if (node !== old) { this.insertBefore(node, old); detach(old); }
    return old;
  }
  // Here and not in each kind of node: some pages take these from here and use them for all.
  get nodeType() { return this._$kindType; }
  get nodeName() { return this._$kindName; }
  get textContent() { return this._$kindText; }
  set textContent(v) { this._$kindText = v; }
  get nodeValue() { return this._$kindValue; }
  set nodeValue(v) { this._$kindValue = v; }
  get _$kindText() { return null; }
  set _$kindText(v) { }
  get _$kindValue() { return null; }
  set _$kindValue(v) { }
  lookupPrefix() { return null; }
  lookupNamespaceURI(prefix) { return prefix ? null : (this.nodeType === 9 ? this.documentElement : this.nodeType === 1 ? this : this.parentElement)?.namespaceURI ?? null; }
  isDefaultNamespace(uri) { return (uri || null) === this.lookupNamespaceURI(null); }
  cloneNode(deep) {
    const copy = this._$copy();
    if (deep) for (const c of this._$c) { const n = c.cloneNode(true); n._$p = copy; copy._$c.push(n); }
    return copy;
  }
}
['ELEMENT_NODE', 'ATTRIBUTE_NODE', 'TEXT_NODE', 'CDATA_SECTION_NODE', , , 'PROCESSING_INSTRUCTION_NODE', 'COMMENT_NODE', 'DOCUMENT_NODE', 'DOCUMENT_TYPE_NODE', 'DOCUMENT_FRAGMENT_NODE']
  .forEach((n, i) => { Node[n] = Node.prototype[n] = i + 1; });
['DISCONNECTED', 'PRECEDING', 'FOLLOWING', 'CONTAINS', 'CONTAINED_BY'].forEach((n, i) => { Node['DOCUMENT_POSITION_' + n] = Node.prototype['DOCUMENT_POSITION_' + n] = 1 << i; });

const detach = (node) => {
  const parent = node._$p;
  if (!parent) return;
  const at = parent._$c.indexOf(node), connected = !booting && custom.size && node.isConnected;
  parent._$c.splice(at, 1);
  node._$p = null;
  note('childList', parent, () => ({ removedNodes: listOf([node]), previousSibling: parent._$c[at - 1] ?? null, nextSibling: parent._$c[at] ?? null }));
  if (connected) for (const n of [node, ...below(node)]) if (n._$custom) attempt(() => n.disconnectedCallback?.());
};
const attempt = (f) => { try { return f(); } catch (e) { fault(e); } };
/** Something came into the page: scripts run, and elements with a class of their own start. */
const arrived = (node) => {
  if (node.nodeType !== 1) return;
  for (const n of [node, ...(node._$c.length ? below(node) : [])]) {
    if (n._$tag === 'script') startScript(n);
    else if (n._$tag === 'link' && /\bstylesheet\b/i.test(n.rel)) setTimeout(() => send(n, 'load'), 50);
    else if (n._$tag?.includes('-')) { upgrade(n); if (n._$custom) attempt(() => n.connectedCallback?.()); }
  }
};

class CharacterData extends Node {
  constructor(text) { super(); this._$t = String(text ?? ''); }
  get data() { return this._$t; }
  set data(v) { const oldValue = this._$t; this._$t = String(v ?? ''); if (this._$t !== oldValue) note('characterData', this, () => ({ oldValue })); }
  get _$kindValue() { return this._$t; }
  set _$kindValue(v) { this.data = v; }
  get _$kindText() { return this._$t; }
  set _$kindText(v) { this.data = v; }
  get length() { return this._$t.length; }
  appendData(t) { this.data += t; }
  substringData(at, n) { return this._$t.substr(at, n); }
  replaceData(at, n, t) { this.data = this._$t.slice(0, at) + t + this._$t.slice(at + n); }
  insertData(at, t) { this.replaceData(at, 0, t); }
  deleteData(at, n) { this.replaceData(at, n, ''); }
  _$copy() { return new this.constructor(this._$t); }
}
class Text extends CharacterData {
  get nodeType() { return 3; } // Asked very often.
  get _$kindType() { return 3; }
  get _$kindName() { return '#text'; }
  get wholeText() { return this._$t; }
  splitText(at) {
    const rest = new Text(this._$t.slice(at));
    this.data = this._$t.slice(0, at);
    this._$p?.insertBefore(rest, this.nextSibling);
    return rest;
  }
}
class Comment extends CharacterData {
  get _$kindType() { return 8; }
  get _$kindName() { return '#comment'; }
}
// Only in XML, but some pages change what they can do.
class CDATASection extends Text {
  get nodeType() { return 4; }
  get _$kindType() { return 4; }
  get _$kindName() { return '#cdata-section'; }
}
class ProcessingInstruction extends CharacterData {
  target = '';
  get _$kindType() { return 7; }
  get _$kindName() { return this.target; }
}

// Selectors.

const compiled = new Map();
const compile = (text) => {
  let known = compiled.get(text);
  if (known) return known;
  let at = 0;
  const wrong = () => problem('SyntaxError', `'${text}' is not a valid selector`);
  const space = () => { const from = at; while (/\s/.test(text[at] ?? '')) at++; return at > from; };
  const name = () => {
    let out = '';
    for (; at < text.length; at++) {
      if (text[at] === '\\') {
        const hex = /^[0-9a-f]{1,6}\s?/i.exec(text.slice(at + 1));
        if (hex) { out += String.fromCodePoint(parseInt(hex[0], 16) || 0xFFFD); at += hex[0].length; } else out += text[++at] ?? '';
      } else if (/[-\w\u0080-\uFFFF]/.test(text[at])) out += text[at];
      else break;
    }
    if (!out) throw wrong();
    return out;
  };
  const list = (ends) => {
    const out = [];
    do { if (out.length) at++; space(); out.push(complex(ends)); space(); } while (text[at] === ',');
    if (ends ? text[at++] !== ')' : at < text.length) throw wrong();
    return out;
  };
  const complex = (relative) => {
    const parts = [];
    let link = ' ';
    if (relative && /[>+~]/.test(text[at])) { link = text[at++]; space(); }
    for (;;) {
      parts.push({ link, tests: simple() });
      const gap = space();
      if (/[>+~]/.test(text[at] ?? '')) { link = text[at++]; space(); } else if (gap && at < text.length && !/[,)]/.test(text[at])) link = ' ';
      else return parts;
    }
  };
  const nth = (count) => {
    const end = text.indexOf(')', at), said = text.slice(at, end).trim().toLowerCase();
    if (end < 0) throw wrong();
    at = end + 1;
    const m = said === 'odd' ? [, '2', '1'] : said === 'even' ? [, '2', '0'] : /^([+-]?\d*)n\s*(?:([+-]\s*\d+))?$/.exec(said) ?? (/^[+-]?\d+$/.test(said) ? [, '0', said] : null);
    if (!m) throw wrong();
    const a = m[1] === '' || m[1] === '+' ? 1 : m[1] === '-' ? -1 : +m[1], b = +(m[2] ?? '0').replace(/\s/g, '');
    return (n) => { const i = count(n) - b; return a ? i % a === 0 && i / a >= 0 : i === 0; };
  };
  const place = (back, same) => (n) => {
    const all = (n._$p?._$c ?? [n]).filter((o) => o.nodeType === 1 && (!same || o._$tag === n._$tag)), i = all.indexOf(n);
    return back ? all.length - i : i + 1;
  };
  const pseudo = (word) => {
    const open = text[at] === '(' && ++at;
    if (open) switch (word) {
      case 'not': { space(); const l = list(true); return (n, s) => !l.some((c) => fits(n, c, s)); }
      case 'is': case 'where': case 'matches': case '-webkit-any': { space(); const l = list(true); return (n, s) => l.some((c) => fits(n, c, s)); }
      case 'has': { space(); const l = list(true); return (n) => l.some((c) => (/[+~]/.test(c[0].link) ? elementsBelow(n._$p, (o) => fits(o, c, n), 1) : elementsBelow(n, (o) => fits(o, c, n), 1)).length > 0); }
      case 'nth-child': return nth(place(false, false));
      case 'nth-last-child': return nth(place(true, false));
      case 'nth-of-type': return nth(place(false, true));
      case 'nth-last-of-type': return nth(place(true, true));
      case 'lang': case 'dir': at = text.indexOf(')', at) + 1; return () => false;
      default: throw wrong();
    }
    const first = place(false, false), last = place(true, false), firstType = place(false, true), lastType = place(true, true);
    switch (word) {
      case 'first-child': return (n) => first(n) === 1;
      case 'last-child': return (n) => last(n) === 1;
      case 'only-child': return (n) => first(n) === 1 && last(n) === 1;
      case 'first-of-type': return (n) => firstType(n) === 1;
      case 'last-of-type': return (n) => lastType(n) === 1;
      case 'only-of-type': return (n) => firstType(n) === 1 && lastType(n) === 1;
      case 'checked': return (n) => n._$tag === 'option' ? n.selected : !!n.checked;
      case 'disabled': return (n) => 'disabled' in n && n.hasAttribute('disabled');
      case 'enabled': return (n) => /^(input|button|select|textarea|option|fieldset)$/.test(n._$tag) && !n.hasAttribute('disabled');
      case 'required': return (n) => n.hasAttribute('required');
      case 'optional': return (n) => /^(input|select|textarea)$/.test(n._$tag) && !n.hasAttribute('required');
      case 'empty': return (n) => !n._$c.some((c) => c.nodeType === 1 || c.nodeType === 3 && c._$t);
      case 'root': return (n) => n === document.documentElement;
      case 'scope': return (n, s) => n === (s === document ? document.documentElement : s);
      case 'focus': case 'focus-visible': return (n) => n === document.activeElement;
      case 'focus-within': return (n) => n.contains(document.activeElement);
      case 'link': case 'any-link': return (n) => n._$tag === 'a' && n.hasAttribute('href');
      case 'defined': return (n) => !n._$tag.includes('-') || !!n._$custom;
      case 'hover': return (n) => !!over && n.contains(over);
      case 'active': case 'visited': case 'target': case 'invalid': case 'autofill': case '-webkit-autofill': case 'fullscreen': case 'modal': case 'popover-open': case 'indeterminate': return () => false;
      case 'valid': return () => true;
      default: throw wrong();
    }
  };
  const simple = () => {
    const tests = [];
    for (;; ) {
      const c = text[at];
      if (c === '*') { at++; tests.push(() => true); }
      else if (c === '#') { at++; const id = name(); tests.push((n) => n._$a.get('id') === id); }
      else if (c === '.') { at++; const word = name(); tests.push((n) => hasClass(n, word)); }
      else if (c === ':') {
        at++;
        // Text that styles add is not in the tree.
        if (text[at] === ':') { at++; name(); tests.push(() => false); } else tests.push(pseudo(name().toLowerCase()));
      } else if (c === '[') {
        const m = /^\[\s*([-\w:.\\]+)\s*(?:([~|^$*]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\]\s]+))\s*([is])?\s*)?\]/i.exec(text.slice(at));
        if (!m) throw wrong();
        at += m[0].length;
        const key = m[1].replaceAll('\\', '').toLowerCase(), how = m[2], low = m[6]?.toLowerCase() === 'i';
        let want = (m[3] ?? m[4] ?? m[5] ?? '').replace(/\\(.)/g, '$1');
        if (low) want = want.toLowerCase();
        tests.push((n) => {
          let v = n.getAttribute(key);
          if (v === null) return false;
          if (low) v = v.toLowerCase();
          switch (how) {
            case undefined: return true;
            case '=': return v === want;
            case '~=': return v.split(/\s+/).includes(want);
            case '|=': return v === want || v.startsWith(want + '-');
            case '^=': return want !== '' && v.startsWith(want);
            case '$=': return want !== '' && v.endsWith(want);
            default: return want !== '' && v.includes(want);
          }
        });
      } else if (c && /[-\w\\\u0080-\uFFFF]/.test(c)) { const tag = name().toLowerCase(); tests.push((n) => n._$tag === tag || n._$tag.toLowerCase() === tag); }
      else break;
    }
    if (!tests.length) throw wrong();
    return tests;
  };
  const result = list(false);
  if (compiled.size > 2000) compiled.clear();
  compiled.set(text, result);
  return result;
};
const hasClass = (n, word) => { const c = n._$a.get('class'); return c !== undefined && (c === word || c.includes(word) && c.split(/\s+/).includes(word)); };
/** `scope`: where the search began; a selector in `:has()` begins there. */
const fits = (n, parts, scope, i = parts.length - 1) => {
  if (n?.nodeType !== 1) return false;
  for (const t of parts[i].tests) if (!t(n, scope)) return false;
  if (i === 0) {
    if (parts[0].link === ' ') return true;
    return parts[0].link === '>' ? n._$p === scope : parts[0].link === '+' ? n.previousElementSibling === scope : n._$p === scope._$p && scope.compareDocumentPosition(n) === 4;
  }
  switch (parts[i].link) {
    case '>': return fits(n._$p, parts, scope, i - 1);
    case '+': return fits(n.previousElementSibling, parts, scope, i - 1);
    case '~': for (let o = n.previousElementSibling; o; o = o.previousElementSibling) if (fits(o, parts, scope, i - 1)) return true; return false;
    default: for (let o = n._$p; o; o = o._$p) if (fits(o, parts, scope, i - 1)) return true; return false;
  }
};
const search = (from, text, first) => {
  text = String(text).trim();
  if (first && /^#[\w-]+$/.test(text) && from === document) { const n = document.getElementById(text.slice(1)); return n ? [n] : []; }
  const list = compile(text);
  return elementsBelow(from, (n) => list.some((c) => fits(n, c, from)), first);
};

/** For all that have elements in them: elements, documents and fragments. */
const parentMethods = {
  querySelector(s) { return search(this, s, true)[0] ?? null; },
  querySelectorAll(s) { return listOf(search(this, s, false)); },
  append(...n) { for (const x of n) this.appendChild(toNode(x)); },
  prepend(...n) { const first = this.firstChild; for (const x of n) this.insertBefore(toNode(x), first); },
  replaceChildren(...n) { for (const c of [...this._$c]) detach(c); this.append(...n); },
  getElementsByTagName(t) { t = String(t).toLowerCase(); return listOf(elementsBelow(this, (n) => t === '*' || n._$tag.toLowerCase() === t), HTMLCollection); },
  getElementsByTagNameNS(ns, t) { t = String(t).toLowerCase(); return listOf(elementsBelow(this, (n) => (t === '*' || n.localName.toLowerCase() === t) && (ns === '*' || n._$ns === (ns || null))), HTMLCollection); },
  getElementsByClassName(c) { const all = String(c).split(/\s+/).filter(Boolean); return listOf(elementsBelow(this, (n) => all.every((w) => hasClass(n, w))), HTMLCollection); },
};
const parentValues = {
  children: { get() { return listOf(this._$c.filter((n) => n.nodeType === 1), HTMLCollection); } },
  childElementCount: { get() { return this._$c.reduce((c, n) => c + (n.nodeType === 1), 0); } },
  firstElementChild: { get() { return this._$c.find((n) => n.nodeType === 1) ?? null; } },
  lastElementChild: { get() { return this._$c.findLast((n) => n.nodeType === 1) ?? null; } },
};
const asParent = (Kind) => { hide(Kind.prototype, parentMethods); for (const k in parentValues) Object.defineProperty(Kind.prototype, k, { ...parentValues[k], configurable: true, enumerable: true }); };
const childMethods = {
  remove() { detach(this); },
  before(...n) { for (const x of n) this._$p?.insertBefore(toNode(x), this); },
  after(...n) { const next = this.nextSibling; for (const x of n) this._$p?.insertBefore(toNode(x), next); },
  replaceWith(...n) { const p = this._$p, next = this.nextSibling; if (!p) return; detach(this); for (const x of n) p.insertBefore(toNode(x), next); },
};
hide(CharacterData.prototype, childMethods);
for (const [name, by] of [['nextElementSibling', 1], ['previousElementSibling', -1]]) {
  const value = { get() { const all = this._$p?._$c; if (!all) return null; for (let i = all.indexOf(this) + by; all[i]; i += by) if (all[i].nodeType === 1) return all[i]; return null; }, configurable: true };
  Object.defineProperty(CharacterData.prototype, name, value);
  Node.prototype._$siblings = { ...(Node.prototype._$siblings ?? {}), [name]: value };
}

class DocumentFragment extends Node {
  get _$kindType() { return 11; }
  get _$kindName() { return '#document-fragment'; }
  get _$kindText() { return textOf(this); }
  set _$kindText(v) { setText(this, v); }
  getElementById(id) { return elementsBelow(this, (n) => n._$a.get('id') === id, true)[0] ?? null; }
  _$copy() { return new DocumentFragment(); }
}
asParent(DocumentFragment);
class ShadowRoot extends DocumentFragment {
  get host() { return this._$host; }
  get mode() { return 'open'; }
  get innerHTML() { return inner(this); }
  set innerHTML(v) { fill(this, v); }
  get activeElement() { return null; }
}

const textOf = (node) => { let out = ''; for (const n of below(node)) if (n.nodeType === 3) out += n._$t; return out; };
const setText = (node, text) => {
  for (const c of [...node._$c]) detach(c);
  text = String(text ?? '');
  if (text) node.appendChild(new Text(text));
};
const escape = (t) => t.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('\u00A0', '&nbsp;');
const voids = new Set('area base br col embed hr img input link meta source track wbr'.split(' '));
const raws = new Set('script style xmp iframe noembed noframes'.split(' '));
const outer = (n) => {
  if (n.nodeType === 3) return raws.has(n._$p?._$tag) ? n._$t : escape(n._$t);
  if (n.nodeType === 8) return `<!--${n._$t}-->`;
  if (n.nodeType === 4) return `<![CDATA[${n._$t}]]>`;
  if (n.nodeType === 7) return `<?${n.target} ${n._$t}?>`;
  let out = '<' + n._$tag;
  for (const [k, v] of n._$a) out += ` ${k}="${String(v).replaceAll('&', '&amp;').replaceAll('"', '&quot;')}"`;
  return out + '>' + (voids.has(n._$tag) ? '' : inner(n) + `</${n._$tag}>`);
};
const inner = (n) => (n._$content ?? n)._$c.map(outer).join('');

/** Nodes from the answer of the HTML reader: parent, number, tag, attributes or text. */
/** Takes one part after the other from a text: all at once would need many times its memory. */
class Parts {
  constructor(text) { this.text = text; this.at = 0; }
  get more() { return this.at < this.text.length; }
  next() { let end = this.text.indexOf('\0', this.at); if (end < 0) end = this.text.length; const part = this.text.slice(this.at, end); this.at = end + 1; return part; }
  /** For names, which come again and again. */
  name() { const n = this.next(), known = Parts.names.get(n); if (known !== undefined) return known; if (Parts.names.size < 5000) Parts.names.set(n, n); return n; }
  static names = new Map();
}
const build = (parts, keep) => {
  const all = [null], roots = [];
  while (parts.more) {
    const parent = +parts.next(), key = +parts.next(), tag = parts.name();
    let node;
    if (tag === '') node = new Text(parts.next());
    else if (tag === '!--') { parts.next(); parts.next(); node = new Comment(parts.next()); }
    else {
      node = make(tag);
      for (let count = +parts.next(); count > 0; count--) { const k = parts.name(), v = parts.next(); if (!node._$a.has(k)) node._$a.set(k, v); }
    }
    if (keep) { node._$k = key; nextKey = Math.max(nextKey, key + 1); }
    all.push(node);
    if (parent === 0) roots.push(node);
    else { const p = all[parent]; const into = p._$tag === 'template' ? (p._$content ??= new DocumentFragment()) : p; node._$p = into; into._$c.push(node); }
  }
  return roots;
};
/** From HTML to nodes that are in nothing yet. */
const read = (html) => {
  const out = [];
  for (const root of build(new Parts(ask(ASK.PARSE, '<body>' + html) ?? ''), false)) {
    for (const n of root._$tag === 'html' ? [...root._$c] : [root]) out.push(...(n._$tag === 'body' ? n._$c : [n]));
  }
  for (const n of out) {
    n._$p = null;
    // Scripts in such text do not run.
    for (const s of [n, ...below(n)]) if (s._$tag === 'script') s._$started = true;
  }
  return out;
};
const fill = (node, html) => {
  if (node._$tag === 'template') node = node.content;
  for (const c of [...node._$c]) detach(c);
  for (const n of read(String(html ?? ''))) node.appendChild(n);
};

// Elements.

const camel = (s) => s.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
const dashed = (s) => s.replace(/[A-Z]/g, (c) => '-' + c.toLowerCase());

class DOMTokenList {
  constructor(node, name) { hide(this, { _$n: node, _$name: name }); }
  get _$all() { return [...new Set((this._$n._$a.get(this._$name) ?? '').split(/\s+/).filter(Boolean))]; }
  _$set(all) { this._$n.setAttribute(this._$name, all.join(' ')); }
  get length() { return this._$all.length; }
  get value() { return this._$n._$a.get(this._$name) ?? ''; }
  set value(v) { this._$n.setAttribute(this._$name, v); }
  item(i) { return this._$all[i] ?? null; }
  contains(w) { return this._$all.includes(String(w)); }
  add(...w) { const all = this._$all, more = w.map(String).filter((x) => x && !all.includes(x)); if (more.length) this._$set([...all, ...new Set(more)]); }
  remove(...w) { const all = this._$all, left = all.filter((x) => !w.includes(x)); if (left.length < all.length) this._$set(left); }
  toggle(w, force) { const on = force ?? !this.contains(w); if (on) this.add(w); else this.remove(w); return !!on; }
  replace(a, b) { const all = this._$all, i = all.indexOf(a); if (i < 0) return false; all[i] = b; this._$set([...new Set(all)]); return true; }
  supports() { return true; }
  forEach(f, self) { this._$all.forEach((w, i) => f.call(self, w, i, this)); }
  [Symbol.iterator]() { return this._$all[Symbol.iterator](); }
  entries() { return this._$all.entries(); }
  toString() { return this.value; }
}

class CSSStyleDeclaration {
  constructor(node, values) { hide(this, { _$n: node, _$v: values }); }
  get _$all() {
    if (!this._$n) return this._$v;
    const text = this._$n._$a.get('style') ?? '';
    if (this._$from !== text) {
      const all = new Map();
      // A semicolon in brackets or quotes does not end a value.
      for (const m of text.matchAll(/([-\w]+)\s*:\s*((?:\([^)]*\)|"[^"]*"|'[^']*'|[^;("'])*)/g)) all.set(m[1].startsWith('--') ? m[1] : m[1].toLowerCase(), m[2].trim());
      hide(this, { _$from: text, _$v: all });
    }
    return this._$v;
  }
  _$write(all) { if (this._$n) { const text = [...all].map(([k, v]) => `${k}: ${v};`).join(' '); this._$n.setAttribute('style', text); hide(this, { _$from: text }); } }
  getPropertyValue(k) { return (this._$all.get(k) ?? '').replace(/\s*!important$/i, ''); }
  getPropertyPriority(k) { return /!important$/i.test(this._$all.get(k) ?? '') ? 'important' : ''; }
  setProperty(k, v, priority) {
    if (v === null || v === undefined || v === '') return void this.removeProperty(k);
    const all = this._$all, text = String(v).trim() + (priority ? ' !important' : '');
    if (all.get(k) !== text) { all.set(k, text); this._$write(all); }
  }
  removeProperty(k) { const all = this._$all, old = this.getPropertyValue(k); if (all.delete(k)) this._$write(all); return old; }
  get cssText() { return this._$n?._$a.get('style') ?? ''; }
  set cssText(v) { this._$n?.setAttribute('style', v); }
  get length() { return this._$all.size; }
  item(i) { return [...this._$all.keys()][i] ?? ''; }
}
const styleOf = (node, values) => new Proxy(new CSSStyleDeclaration(node, values), {
  get(t, k) { return typeof k === 'symbol' || k in t ? Reflect.get(t, k, t) : k === 'cssFloat' ? t.getPropertyValue('float') : t.getPropertyValue(dashed(k)); },
  set(t, k, v) { if (typeof k === 'symbol' || k in t) return Reflect.set(t, k, v, t); t.setProperty(k === 'cssFloat' ? 'float' : dashed(k).replace(/^(webkit|moz|ms)-/, '-$1-'), v); return true; },
  has(t, k) { return typeof k === 'string' && (k in t || /^[a-zA-Z]+$/.test(k)); },
});

let boxes = new Map(), scroll = { x: 0, y: 0, w: 1280, h: 600, all: 600 };
class DOMRect {
  constructor(x = 0, y = 0, width = 0, height = 0) { Object.assign(this, { x, y, width, height }); }
  get left() { return this.x; } get top() { return this.y; }
  get right() { return this.x + this.width; } get bottom() { return this.y + this.height; }
  toJSON() { return { ...this, left: this.left, top: this.top, right: this.right, bottom: this.bottom }; }
}
class Attr { constructor(node, name) { this.ownerElement = node; this.name = this.localName = this.nodeName = name; this.specified = true; this.namespaceURI = null; }
  get value() { return this.ownerElement?.getAttribute(this.name) ?? this._$v ?? ''; } set value(v) { if (this.ownerElement) this.ownerElement.setAttribute(this.name, v); else this._$v = String(v); } }

/** The few attributes of an element: names and values in turn. A Map takes five times the
 *  memory, and pages have ten thousands of elements. */
class Attrs extends Array {
  _$at(k) { let i = this.indexOf(k); while (i > 0 && i & 1) i = this.indexOf(k, i + 1); return i; }
  has(k) { return this._$at(k) >= 0; }
  get(k) { const i = this._$at(k); return i < 0 ? undefined : this[i + 1]; }
  set(k, v) { const i = this._$at(k); if (i < 0) this.push(k, v); else this[i + 1] = v; }
  delete(k) { const i = this._$at(k); if (i >= 0) this.splice(i, 2); return i >= 0; }
  get size() { return this.length / 2; }
  *entries() { for (let i = 0; i < this.length; i += 2) yield [this[i], this[i + 1]]; }
  *keys() { for (let i = 0; i < this.length; i += 2) yield this[i]; }
  [Symbol.iterator]() { return this.entries(); }
}
class Element extends Node {
  constructor(tag, ns = HTML) {
    super();
    this._$tag = tag; this._$a = new Attrs(); this._$ns = ns;
    if (tag === 'base') bases.push(this);
  }
  get nodeType() { return 1; }
  get _$kindType() { return 1; }
  get tagName() { return this._$ns === HTML ? this._$tag.toUpperCase() : this._$tag; }
  get _$kindName() { return this.tagName; }
  get localName() { return this._$prefix ? this._$tag.slice(this._$prefix.length + 1) : this._$tag; }
  get namespaceURI() { return this._$ns; }
  get prefix() { return this._$prefix ?? null; }
  getAttribute(k) { return this._$a.get(this._$name(k)) ?? null; }
  _$name(k) { return this._$ns === HTML ? String(k).toLowerCase() : String(k); }
  setAttribute(k, v) {
    k = this._$name(k); v = String(v);
    if (!k || /[\s>/=\0]/.test(k)) throw problem('InvalidCharacterError', `'${k}' is not a valid name`);
    const oldValue = this._$a.get(k) ?? null;
    this._$a.set(k, v);
    if (k.startsWith('on')) this._$on?.delete(k.slice(2));
    if (oldValue !== v || watching) note('attributes', this, () => ({ attributeName: k, oldValue }));
    if (this._$custom) this._$told(k, oldValue, v);
    if (k === 'src' && this._$tag === 'script' && !booting && this.isConnected) startScript(this);
    if (k === 'src' && this._$tag === 'img' && !booting && oldValue !== v) loadPicture(this);
    if (k === 'src' && !booting && (this._$tag === 'audio' || this._$tag === 'video') && this.preload !== 'none') setTimeout(() => loadMedia(this, false), 0);
    if ((k === 'width' || k === 'height') && this._$tag === 'canvas') surfaces.get(this)?.reset(this.width, this.height);
  }
  _$told(k, a, b) { if (this.constructor.observedAttributes?.includes(k)) attempt(() => this.attributeChangedCallback?.(k, a, b, null)); }
  removeAttribute(k) {
    k = this._$name(k);
    const oldValue = this._$a.get(k);
    if (oldValue === undefined) return;
    this._$a.delete(k);
    if (k.startsWith('on')) this._$on?.delete(k.slice(2));
    note('attributes', this, () => ({ attributeName: k, oldValue }));
    if (this._$custom) this._$told(k, oldValue, null);
  }
  hasAttribute(k) { return this._$a.has(this._$name(k)); }
  toggleAttribute(k, force) { const on = force ?? !this.hasAttribute(k); if (!on) this.removeAttribute(k); else if (!this.hasAttribute(k)) this.setAttribute(k, ''); return !!on; }
  hasAttributes() { return this._$a.size > 0; }
  getAttributeNames() { return [...this._$a.keys()]; }
  getAttributeNS(ns, k) { return this.getAttribute(k) ?? (ns ? [...this._$a].find(([name]) => name.endsWith(':' + k))?.[1] : null) ?? null; }
  setAttributeNS(_, k, v) { this.setAttribute(k, v); }
  removeAttributeNS(_, k) { this.removeAttribute(k); }
  hasAttributeNS(_, k) { return this.hasAttribute(k); }
  getAttributeNode(k) { return this.hasAttribute(k) ? new Attr(this, this._$name(k)) : null; }
  setAttributeNode(a) { this.setAttribute(a.name, a.value); return null; }
  get attributes() {
    const all = listOf([...this._$a.keys()].map((k) => new Attr(this, k)), HTMLCollection);
    hide(all, { getNamedItem: (k) => this.getAttributeNode(k), removeNamedItem: (k) => this.removeAttribute(k), setNamedItem: (a) => this.setAttributeNode(a) });
    for (const a of all) if (!(a.name in all)) hide(all, { [a.name]: a });
    return all;
  }
  get id() { return this._$a.get('id') ?? ''; } set id(v) { this.setAttribute('id', v); }
  get className() { return this._$a.get('class') ?? ''; } set className(v) { this.setAttribute('class', v); }
  get slot() { return this._$a.get('slot') ?? ''; } set slot(v) { this.setAttribute('slot', v); }
  get classList() { return this._$classes ??= new DOMTokenList(this, 'class'); }
  set classList(v) { this.className = v; }
  get _$kindText() { return textOf(this); } set _$kindText(v) { setText(this, v); }
  get innerHTML() { return inner(this); } set innerHTML(v) { fill(this, v); }
  get outerHTML() { return outer(this); }
  set outerHTML(v) { this.replaceWith(...read(v)); }
  insertAdjacentHTML(where, html) { this._$beside2(where, read(String(html))); }
  insertAdjacentElement(where, n) { this._$beside2(where, [n]); return n; }
  insertAdjacentText(where, t) { this._$beside2(where, [new Text(t)]); }
  _$beside2(where, nodes) {
    const how = { beforebegin: 'before', afterbegin: 'prepend', beforeend: 'append', afterend: 'after' }[String(where).toLowerCase()];
    if (!how) throw problem('SyntaxError', `'${where}' is not a place`);
    this[how](...nodes);
  }
  matches(s) { return compile(String(s).trim()).some((c) => fits(this, c, this)); }
  webkitMatchesSelector(s) { return this.matches(s); }
  closest(s) { const list = compile(String(s).trim()); for (let n = this; n?.nodeType === 1; n = n._$p) if (list.some((c) => fits(n, c, this))) return n; return null; }
  attachShadow() { const root = new ShadowRoot(); hide(root, { _$host: this }); hide(this, { _$shadow: root }); note('childList', this, () => ({})); return root; }
  get shadowRoot() { return this._$shadow ?? null; }
  get _$box() { return boxes.get(this._$k); }
  // What was not laid out yet is most likely as wide as what it is in: with 0 many never fill themselves.
  get _$wide() {
    let n = this;
    while (n && !n._$box && boxes.size && n._$k >= boxedKey && !inlineTags.has(n._$tag) && !n._$a?.has('hidden')) n = n._$host ?? n._$p;
    return n === document ? scroll.w : n?._$box?.[2] ?? 0;
  }
  getBoundingClientRect() { const b = this._$box; return b ? new DOMRect(b[0] - scroll.x, b[1] - scroll.y, b[2], b[3]) : new DOMRect(); }
  getClientRects() { return this._$box ? [this.getBoundingClientRect()] : []; }
  get clientWidth() { return this === document.documentElement ? scroll.w : this._$wide; }
  get clientHeight() { return this === document.documentElement ? scroll.h : this._$box?.[3] ?? 0; }
  get clientLeft() { return 0; } get clientTop() { return 0; }
  get scrollWidth() { return this.clientWidth; }
  get scrollHeight() { return this === document.documentElement || this === document.body ? scroll.all : this.clientHeight; }
  get scrollTop() { return this === document.documentElement ? scroll.y : 0; } set scrollTop(v) { if (this === document.documentElement || this === document.body) g.scrollTo(0, v); }
  get scrollLeft() { return 0; } set scrollLeft(v) { }
  scrollIntoView() { ask(ASK.SCROLL, join(this._$k, '')); }
  scrollTo() { } scroll() { } scrollBy() { }
  setPointerCapture() { } releasePointerCapture() { } hasPointerCapture() { return false; }
  requestFullscreen() { return Promise.reject(new TypeError('not allowed')); }
  animate() { const a = { finished: Promise.resolve(), onfinish: null, cancel() { }, play() { }, pause() { }, finish() { }, addEventListener() { }, currentTime: 0, playState: 'finished' }; setTimeout(() => a.onfinish?.({}), 0); return a; }
  getAnimations() { return []; }
  checkVisibility() { return !!this._$box; }
  _$copy() { const n = this.constructor === Element ? new Element(this._$tag, this._$ns) : make(this._$tag, this._$ns); if (this._$prefix) hide(n, { _$prefix: this._$prefix }); for (const [k, v] of this._$a) n._$a.set(k, v); if (this._$content) n._$content = this._$content.cloneNode(true); if (this._$started) n._$started = true; return n; }
}
asParent(Element);
hide(Element.prototype, childMethods);
for (const k in Node.prototype._$siblings) Object.defineProperty(Element.prototype, k, Node.prototype._$siblings[k]);
delete Node.prototype._$siblings;
/** Properties that are the same as an attribute. */
const reflect = (Kind, texts = '', flags = '', numbers = '', addresses = '') => {
  const add = (names, make) => { for (const item of names.split(' ').filter(Boolean)) { const [prop, attr = prop.toLowerCase()] = item.split('='); Object.defineProperty(Kind.prototype, prop, { configurable: true, enumerable: true, ...make(attr) }); } };
  add(texts, (a) => ({ get() { return this._$a.get(a) ?? ''; }, set(v) { this.setAttribute(a, v); } }));
  add(flags, (a) => ({ get() { return this._$a.has(a); }, set(v) { this.toggleAttribute(a, !!v); } }));
  add(numbers, (a) => ({ get() { return parseInt(this._$a.get(a)) || 0; }, set(v) { this.setAttribute(a, v | 0); } }));
  add(addresses, (a) => ({ get() { const v = this._$a.get(a); return v === undefined ? '' : absolute(v); }, set(v) { this.setAttribute(a, v); } }));
};
const SVG = 'http://www.w3.org/2000/svg';
class SVGElement extends Element {
  constructor(tag = 'g') { super(tag, SVG); }
  get style() { return this._$style ??= styleOf(this); }
  get dataset() { return dataOf(this); }
  getBBox() { return new DOMRect(); } getTotalLength() { return 0; } getComputedTextLength() { return 0; }
  focus() { } blur() { }
}
const dataOf = (node) => node._$data ??= new Proxy({}, {
  get: (_, k) => typeof k === 'string' ? node._$a.get('data-' + dashed(k)) : undefined,
  set: (_, k, v) => { node.setAttribute('data-' + dashed(k), v); return true; },
  has: (_, k) => typeof k === 'string' && node._$a.has('data-' + dashed(k)),
  deleteProperty: (_, k) => { node.removeAttribute('data-' + dashed(k)); return true; },
  ownKeys: () => [...node._$a.keys()].filter((k) => k.startsWith('data-')).map((k) => camel(k.slice(5))),
  getOwnPropertyDescriptor: (_, k) => { const value = node._$a.get('data-' + dashed(String(k))); return value === undefined ? undefined : { value, writable: true, enumerable: true, configurable: true }; },
});

/** By name, and the names by class. */
const custom = new Map(), customNames = new Map(), waitingFor = new Map();
let upgrading = null;
class HTMLElement extends Element {
  constructor(tag) {
    if (upgrading) { const n = upgrading; upgrading = null; Object.setPrototypeOf(n, new.target.prototype); return n; }
    if (typeof tag !== 'string') { tag = customNames.get(new.target); if (typeof tag !== 'string') throw new TypeError('Illegal constructor'); }
    super(tag);
    if (custom.get(tag) === new.target) hide(this, { _$custom: true });
  }
  get style() { return this._$style ??= styleOf(this); } set style(v) { this.setAttribute('style', v); }
  get dataset() { return dataOf(this); }
  get innerText() { return textOf(this); } set innerText(v) { setText(this, v); }
  get outerText() { return textOf(this); }
  get offsetWidth() { return this._$wide; } get offsetHeight() { return this._$box?.[3] ?? 0; }
  get offsetTop() { return this._$box?.[1] ?? 0; } get offsetLeft() { return this._$box?.[0] ?? 0; }
  get offsetParent() { return this._$box ? document.body : null; }
  get tabIndex() { return parseInt(this._$a.get('tabindex') ?? (/^(a|input|button|select|textarea)$/.test(this._$tag) ? 0 : -1)); } set tabIndex(v) { this.setAttribute('tabindex', v); }
  get contentEditable() { return this._$a.get('contenteditable') ?? 'inherit'; } set contentEditable(v) { this.setAttribute('contenteditable', v); }
  get isContentEditable() { return false; }
  get draggable() { return this._$a.get('draggable') === 'true'; } set draggable(v) { this.setAttribute('draggable', v); }
  focus() { if (this !== document.activeElement && this.isConnected) focusOn(this, true); }
  blur() { if (this === document.activeElement) focusOn(null, true); }
  click() { if (press(this, {})) follow(this); }
  attachInternals() { return { setFormValue() { }, setValidity() { }, states: new Set(), shadowRoot: this.shadowRoot }; }
  showPopover() { this.setAttribute('open', ''); } hidePopover() { this.removeAttribute('open'); }
}
reflect(HTMLElement, 'title lang dir accessKey role ariaLabel=aria-label ariaExpanded=aria-expanded ariaHidden=aria-hidden nonce', 'hidden inert autofocus');
for (const type of ('click dblclick mousedown mouseup mousemove mouseover mouseout mouseenter mouseleave keydown keyup keypress input change submit reset focus blur load error scroll wheel ' +
  'touchstart touchend touchmove touchcancel pointerdown pointerup pointermove pointerover pointerout pointerenter pointerleave contextmenu select toggle paste copy cut drag dragstart dragend dragover drop transitionend animationend abort ' +
  'play playing pause ended timeupdate loadstart loadedmetadata loadeddata canplay canplaythrough durationchange volumechange ratechange seeking seeked waiting stalled suspend progress emptied').split(' ')) {
  const value = { get() { return handlerOf(this, type) ?? null; }, set(f) { (this._$on ??= new Map()).set(type, typeof f === 'function' ? f : null); }, configurable: true, enumerable: true };
  Object.defineProperty(Element.prototype, 'on' + type, value);
}

reflect(HTMLElement, 'nonce');
const kinds = {};
const kind = (name, tags, base = HTMLElement) => { const Kind = { [name]: class extends base { } }[name]; for (const t of tags.split(' ').filter(Boolean)) kinds[t] = Kind; hide(g, { [name]: Kind }); return Kind; };
for (const [name, tags] of Object.entries({ Div: 'div', Span: 'span', Paragraph: 'p', Heading: 'h1 h2 h3 h4 h5 h6', UList: 'ul', OList: 'ol', LI: 'li', Body: 'body', Head: 'head', Html: 'html',
  TableCell: 'td th', TableSection: 'tbody thead tfoot', Pre: 'pre', BR: 'br', HR: 'hr', Title: 'title', Base: 'base', Quote: 'blockquote q', Picture: 'picture', Slot: 'slot', Unknown: '' })) kind(`HTML${name}Element`, tags);

const addressParts = (Kind) => { for (const p of ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin']) Object.defineProperty(Kind.prototype, p, { get() { try { return new URL(this.href)[p]; } catch { return ''; } }, set(v) { const u = new URL(this.href); u[p] = v; this.href = u.href; }, configurable: true }); };
const Anchor = kind('HTMLAnchorElement', 'a area');
reflect(Anchor, 'target rel download hreflang type ping referrerPolicy', '', '', 'href');
addressParts(Anchor);
Object.defineProperty(Anchor.prototype, 'text', { get() { return textOf(this); }, set(v) { setText(this, v); } });
Anchor.prototype.toString = function () { return this.href; };
reflect(kinds.body, 'bgColor text link vLink aLink background');
reflect(kind('HTMLMetaElement', 'meta'), 'name content httpEquiv=http-equiv');
const Link = kind('HTMLLinkElement', 'link');
reflect(Link, 'rel type media as crossOrigin', 'disabled', '', 'href');
Object.defineProperty(Link.prototype, 'relList', { get() { return new DOMTokenList(this, 'rel'); } });
Object.defineProperty(Link.prototype, 'sheet', { get() { return { cssRules: [], insertRule() { return 0; }, deleteRule() { }, disabled: false, ownerNode: this }; } });
const Style = kind('HTMLStyleElement', 'style');
reflect(Style, 'type media');
/** Rules, and the elements that hold their text. Rules that are added one by one are text
 *  at the end of the element. */
class CSSStyleSheet {
  constructor() { hide(this, { _$in: new Map(), _$t: '' }); this.cssRules = []; this.disabled = false; this.ownerNode = null; this.type = 'text/css'; this.media = { mediaText: '', length: 0 }; }
  get rules() { return this.cssRules; }
  _$write() { if (this.ownerNode) return; const text = this._$t + this.cssRules.map((r) => r.cssText).join('\n'); for (const n of this._$in.values()) setText(n, text); }
  insertRule(text, at = 0) { text = String(text); this.cssRules.splice(at, 0, { cssText: text, selectorText: text.split('{')[0].trim(), type: 1 }); if (this.ownerNode) this.ownerNode.appendChild(new Text(text + '\n')); this._$write(); return at; }
  deleteRule(at) { const [r] = this.cssRules.splice(at, 1), t = this.ownerNode?._$c.find((c) => c._$t === r?.cssText + '\n'); if (t) detach(t); this._$write(); }
  addRule(name, text, at) { this.insertRule(`${name} { ${text} }`, at ?? this.cssRules.length); return -1; } removeRule(at) { this.deleteRule(at); }
  replaceSync(text) { this._$t = String(text); this.cssRules = []; this._$write(); }
  replace(text) { this.replaceSync(text); return Promise.resolve(this); }
}
/** Lets a document or a shadow use sheets that belong to no element. */
const adopts = (Kind) => Object.defineProperty(Kind.prototype, 'adoptedStyleSheets', {
  get() { return this._$sheets ?? hide(this, { _$sheets: [] }) ?? this._$sheets; },
  set(list) {
    list = [...list];
    for (const old of this._$sheets ?? []) if (!list.includes(old)) { const n = old._$in.get(this); old._$in.delete(this); if (n) detach(n); }
    hide(this, { _$sheets: list });
    for (const sheet of list) if (!sheet._$in.has(this)) { const n = make('style'); sheet._$in.set(this, n); (this.head ?? this).appendChild(n); }
    for (const sheet of list) sheet._$write();
  }, configurable: true,
});
adopts(ShadowRoot);
/** What an element with a shadow has for one of the places in it. */
const givenTo = (slot) => { const name = slot._$a.get('name') ?? ''; return (slot.getRootNode()._$host?._$c ?? []).filter((c) => c.nodeType !== 8 && (c._$a?.get('slot') ?? '') === name); };
hide(g.HTMLSlotElement.prototype, { assignedNodes(o) { const l = givenTo(this); return l.length || !o?.flatten ? l : [...this._$c]; }, assignedElements(o) { return this.assignedNodes(o).filter((n) => n.nodeType === 1); } });
Object.defineProperty(Style.prototype, 'sheet', { get() { if (!this._$sheet) { const sheet = new CSSStyleSheet(); sheet.ownerNode = this; hide(this, { _$sheet: sheet }); } return this._$sheet; } });
const Image = kind('HTMLImageElement', 'img');
reflect(Image, 'alt srcset sizes loading decoding crossOrigin useMap referrerPolicy fetchPriority', 'isMap', '', 'src');
for (const side of ['width', 'height']) {
  const at = side === 'width' ? 2 : 3;
  Object.defineProperty(Image.prototype, side, { get() { return this._$box?.[at] ?? (parseInt(this._$a.get(side)) || this._$pic?.surface?.[side[0]] || 0); }, set(v) { this.setAttribute(side, v); }, configurable: true });
  Object.defineProperty(Image.prototype, side === 'width' ? 'naturalWidth' : 'naturalHeight', { get() { return this._$pic?.surface?.[side[0]] ?? (this[side] || 1); } });
}
Object.defineProperty(Image.prototype, 'complete', { get() { return !this._$pic?.waits; } });
Object.defineProperty(Image.prototype, 'currentSrc', { get() { return this.src; } });
Image.prototype.decode = function () {
  if (!this._$pic?.waits) return Promise.resolve();
  return new Promise((yes, no) => { this.addEventListener('load', () => yes(), { once: true }); this.addEventListener('error', () => no(problem('EncodingError', 'This picture cannot be shown')), { once: true }); });
};
const Script = kind('HTMLScriptElement', 'script');
reflect(Script, 'type charset crossOrigin integrity event', 'defer noModule', '', 'src');
Object.defineProperty(Script.prototype, 'async', { get() { return this._$a.has('async') || !!this._$made; }, set(v) { this._$made = false; this.toggleAttribute('async', !!v); } });
Object.defineProperty(Script.prototype, 'text', { get() { return textOf(this); }, set(v) { setText(this, v); } });
Script.supports = (t) => t === 'classic' || t === 'module';
const Template = kind('HTMLTemplateElement', 'template');
Object.defineProperty(Template.prototype, 'content', { get() { return this._$content ??= new DocumentFragment(); } });
const Frame = kind('HTMLIFrameElement', 'iframe');
reflect(Frame, 'name width height allow loading srcdoc', 'allowFullscreen', '', 'src');
Object.defineProperty(Frame.prototype, 'contentWindow', { get() { if (!this.isConnected) return null; if (!this._$win) hide(this, { _$win: new FrameWindow(this._$k, this) }); return this._$win; } });
/** The window of another page around or within this one: all one can do is to write to it, and
 *  to lead it elsewhere. `n`: its element. */
class FrameWindow {
  constructor(to, n) { hide(this, { _$to: to, _$n: n }); }
  postMessage(data, target = '/') {
    if (target && typeof target === 'object') target = target.targetOrigin ?? '/';
    if (target === '/') target = here.origin;
    else if (target !== '*') try { target = new URL(target).origin; } catch { throw problem('SyntaxError', `'${target}' is not a valid origin`); }
    // The page in it may only come with what has changed.
    if (this._$n) flush();
    ask(ASK.POST, join(this._$to, target) + '\0' + pack(data));
  }
  get self() { return this; } get window() { return this; } get frames() { return this; } get length() { return 0; } get closed() { return !!this._$n && !this._$n.isConnected; } get opener() { return null; }
  get parent() { return this._$n ? g : g.top; } get top() { return g.top; }
  get location() { const to = (a) => this.location = a; return { assign: to, replace: to, get href() { throw foreign(); }, set href(a) { to(a); }, toString() { throw foreign(); } }; }
  set location(a) { if (this._$n) this._$n.src = absolute(a); else open(a, 3); }
  focus() { } blur() { } close() { }
}
const foreign = () => problem('SecurityError', 'This belongs to another page');
for (const name of ['document', 'localStorage', 'sessionStorage', 'history', 'navigator', 'frameElement', 'origin', 'name', 'addEventListener']) Object.defineProperty(FrameWindow.prototype, name, { get() { if (this._$n && isBlank(this._$n)) return blank(this, name); throw foreign(); } });
/** An element without an address has an empty page of the same site, which has none of its own scripts. */
const isBlank = (n) => /^(about:blank)?$/i.test((n._$a.get('src') ?? '').trim()) && !n._$a.has('srcdoc');
const blank = (w, name) => {
  if (name === 'document') { if (!w._$d) hide(w, { _$d: parsed('') }); return w._$d; }
  return { localStorage, sessionStorage, navigator, frameElement: w._$n, origin: here.origin, name: w._$n._$a.get('name') ?? '', addEventListener() { } }[name];
};
/** What a page says to another as text: a list of values that name each other by number. */
const views = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, DataView];
const pack = (v) => {
  const all = [], seen = new Map();
  const put = (v) => {
    if (typeof v === 'function' || typeof v === 'symbol' || v instanceof EventTarget) throw problem('DataCloneError', 'This cannot be sent');
    if (seen.has(v)) return seen.get(v);
    const at = all.push(0) - 1;
    seen.set(v, at);
    const kind = views.findIndex((k) => v instanceof k);
    all[at] = v === undefined ? ['none'] : typeof v === 'bigint' ? ['big', String(v)] : typeof v === 'number' && !Number.isFinite(v) ? ['number', String(v)] : v === null || typeof v !== 'object' ? ['is', v]
      : v instanceof Date ? ['date', +v] : v instanceof RegExp ? ['pattern', v.source, v.flags] : v instanceof Error ? ['error', String(v.name), String(v.message)]
      : v instanceof ArrayBuffer ? ['bytes', bytes(1, new Uint8Array(v))] : kind >= 0 ? ['view', kind, put(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength))]
      : v instanceof Map ? ['map', ...[...v].flat().map(put)] : v instanceof Set ? ['set', ...[...v].map(put)]
      : Array.isArray(v) ? ['list', ...Array.from(v, put)] : ['object', ...Object.keys(v).flatMap((k) => [k, put(v[k])])];
    return at;
  };
  put(v);
  return JSON.stringify(all);
};
/** Another page may have written it, so nothing in it is trusted. */
const unpack = (text) => {
  const all = JSON.parse(text), made = new Map();
  const get = (at) => {
    if (made.has(at)) return made.get(at);
    const [what, ...rest] = all[at], keep = (v) => { made.set(at, v); return v; };
    switch (what) {
      case 'none': return undefined;
      case 'big': return BigInt(rest[0]);
      case 'number': return Number(rest[0]);
      case 'is': return typeof rest[0] === 'object' ? null : rest[0];
      case 'date': return keep(new Date(rest[0]));
      case 'pattern': return keep(new RegExp(String(rest[0]), String(rest[1])));
      case 'error': { const E = { TypeError, RangeError, SyntaxError, ReferenceError }[rest[0]] ?? Error; return keep(new E(rest[1])); }
      case 'bytes': return keep(bytes(0, String(rest[0])).buffer);
      case 'view': return keep(new views[rest[0]](get(rest[1])));
      case 'map': { const m = keep(new Map()); for (let i = 0; i < rest.length; i += 2) m.set(get(rest[i]), get(rest[i + 1])); return m; }
      case 'set': { const s = keep(new Set()); for (const i of rest) s.add(get(i)); return s; }
      case 'list': { const l = keep([]); for (const i of rest) l.push(get(i)); return l; }
      case 'object': { const o = keep({}); for (let i = 0; i < rest.length; i += 2) Object.defineProperty(o, rest[i], { value: get(rest[i + 1]), writable: true, enumerable: true, configurable: true }); return o; }
    }
    throw new TypeError('This is no message');
  };
  return get(0);
};
Object.defineProperty(Frame.prototype, 'contentDocument', { get() { return isBlank(this) && this.isConnected ? this.contentWindow?.document ?? null : null; } });
const Canvas = kind('HTMLCanvasElement', 'canvas');
for (const [side, usual] of [['width', 300], ['height', 150]]) Object.defineProperty(Canvas.prototype, side, { get() { const n = parseInt(this._$a.get(side)); return n >= 0 ? n : usual; }, set(v) { this.setAttribute(side, Math.max(0, v | 0)); }, configurable: true, enumerable: true });
const Media = kind('HTMLMediaElement', '');
reflect(Media, 'preload crossOrigin', 'autoplay loop controls defaultMuted=muted playsInline', '', 'src');
/** Of pairs: from where to where, in seconds. */
class TimeRanges {
  constructor(all) { hide(this, { _$r: all }); }
  get length() { return this._$r.length; }
  start(i) { if (!this._$r[i >>>= 0]) throw problem('IndexSizeError', 'There is no such part'); return this._$r[i][0]; }
  end(i) { this.start(i); return this._$r[i >>> 0][1]; }
}
const upTo = (end) => new TimeRanges(end > 0 ? [[0, end]] : []);
class MediaError { constructor(code, message) { this.code = code; this.message = message; } }
Object.assign(MediaError, { MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 });
/** By element; the Browser loads and plays the sound and says how it goes on. */
const heard = new Map();
/** `at` is in seconds, at the time `since`; `url` what is loaded; `on` whether it is heard now. */
const mediaOf = (n) => { let m = n._$m; if (!m) hide(n, { _$m: m = { url: '', gone: false, at: 0, since: 0, on: false, paused: true, ended: false, length: NaN, size: [0, 0], volume: 1, muted: n._$a.has('muted'), rate: 1, ready: 0, error: null, done: [], source: null, given: null, goal: -1, waits: false } }); return m; };
/** Of H.264 not with full colours, and of H.265 not what is meant for screens. */
const patented = (codec) => hasH264 && /^avc[13](\.(42|4d|64|6e|7a)[0-9a-f]{4})?$/.test(codec) || hasH265 && /^h(vc|ev)1(\.[1-4](\.|$)|$)/.test(codec);
const playable = (type) => {
  type = String(type).toLowerCase();
  if (/^audio\/(mpeg|mp3|wav|wave|x-wav|flac|x-flac|aac|aacp|x-m4a|opus)\b/.test(type)) return 'probably';
  if (/^audio\/(mp4|ogg|webm)\b|^video\/(mp4|webm)\b|^application\/ogg/.test(type)) { const codecs = /codecs\s*=\s*["']?([^"']*)/.exec(type)?.[1]; return codecs === undefined ? 'maybe' : codecs.split(',').map((c) => c.trim()).every((c) => patented(c) || /^(mp4a\.40\.(2|5|29)|mp4a\.67|mp3|vorbis|opus|flac)$|^(vp8|vp9|vp09|vp08|av01)(\.|$)/.test(c)) ? 'probably' : ''; }
  return '';
};
const mediaUrl = (n) => {
  if (n._$m?.given) return n._$m.given[1];
  if (n._$a.get('src')) return n.src;
  // What is only called MP4 can have pictures that cannot be shown, but then there is still its sound.
  const type = (c) => (c._$a.get('type') ?? '').trim(), all = n._$c.filter((c) => c._$tag === 'source' && c._$a.get('src'));
  const source = all.find((c) => type(c) !== 'video/mp4' && (!type(c) || playable(type(c)))) ?? all.find((c) => n._$tag === 'video' && /^video\/mp4/.test(type(c)));
  return source ? absolute(source._$a.get('src')) : '';
};
const loudness = (n, m) => ask(ASK.MEDIA, join(n._$k, 'volume', m.muted ? 0 : Math.round(m.volume * 100)));
const silence = (n, m, why) => { m.on = false; for (const [, no] of m.done.splice(0)) no(why); };
/** `again`: also if it is loaded already. */
const loadMedia = (n, again) => {
  const m = mediaOf(n), url = mediaUrl(n);
  if (!url || !again && m.url === url && !m.gone) return m;
  silence(n, m, problem('AbortError', 'Something else is loaded'));
  if (m.source) letGo(m);
  if (!m.gone) Object.assign(m, { at: 0, ended: false, paused: true });
  Object.assign(m, { url, gone: false, length: NaN, ready: 0, error: null, goal: -1, waits: false });
  heard.set(n._$k, n);
  const pieces = /^blob:/i.test(url) && blobs.get(url);
  if (pieces instanceof MediaSource) {
    send(n, 'loadstart');
    if (pieces._$n) { setTimeout(() => tell.MEDIA(n._$k, 'failed', 'it is played elsewhere'), 0); return m; }
    ask(ASK.MEDIA, join(n._$k, 'pieces', url));
    if (m.volume !== 1 || m.muted) loudness(n, m);
    m.source = pieces;
    pieces._$n = n;
    setTimeout(() => { if (pieces._$n === n) pieces._$go('open'); }, 0);
    return m;
  }
  let data = '';
  if (/^(data|blob):/i.test(url)) {
    const own = /^data:/i.test(url) ? fromDataUrl(url) : blobs.get(url)?._$d;
    data = own?.length ? '\0' + bytes(1, asBytes(own)) : null;
  }
  send(n, 'loadstart');
  if (data === null) { setTimeout(() => tell.MEDIA(n._$k, 'failed', 'there is nothing in it'), 0); return m; }
  ask(ASK.MEDIA, join(n._$k, 'load', url) + data);
  if (m.volume !== 1 || m.muted) loudness(n, m);
  if (m.at) ask(ASK.MEDIA, join(n._$k, 'seek', Math.round(m.at * 1000)));
  return m;
};
const mediaNow = (m) => { const at = m.at + (m.on && !m.waits ? Math.min(1, (now() - m.since) / 1000) : 0); return m.length ? Math.min(at, m.length) : at; };
hide(Media.prototype, {
  play() {
    const m = loadMedia(this, !!mediaOf(this).error);
    if (!m.url) return Promise.reject(problem('NotSupportedError', 'There is nothing to play'));
    if (m.ended) { m.at = 0; m.ended = false; }
    if (m.paused) { m.paused = false; setTimeout(() => { if (!m.paused) send(this, 'play'); }, 0); }
    ask(ASK.MEDIA, join(this._$k, 'play'));
    return m.on ? Promise.resolve() : new Promise((yes, no) => m.done.push([yes, no]));
  },
  pause() {
    const m = mediaOf(this);
    if (m.paused) return;
    m.at = mediaNow(m); m.paused = true;
    silence(this, m, problem('AbortError', 'It was paused'));
    ask(ASK.MEDIA, join(this._$k, 'pause'));
    setTimeout(() => { send(this, 'timeupdate'); send(this, 'pause'); }, 0);
  },
  load() { loadMedia(this, true); }, fastSeek(t) { this.currentTime = t; }, canPlayType: playable, addTextTrack(kind, label, language) { const t = new TextTrack(kind, label, language, 'hidden'); listOfTracks(this, 0)._$own.push(t); listOfTracks(this, 0); return t; }, captureStream() { throw problem('NotSupportedError', 'This Browser records nothing'); }, setSinkId() { return Promise.resolve(); },
  HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4, NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3,
});
for (const [name, get, set] of [
  ['currentTime', (m) => mediaNow(m), (m, v, n) => {
    if (!Number.isFinite(v = +v)) throw new TypeError('The time must be a number');
    m.at = Math.max(0, m.length ? Math.min(v, m.length) : v); m.since = now(); m.ended = false;
    if (m.url && !m.gone) ask(ASK.MEDIA, join(n._$k, 'seek', Math.round(m.at * 1000)));
    // Pieces for that place may still have to come.
    if (m.source) { m.goal = Math.round(m.at * 1000); setTimeout(() => { send(n, 'seeking'); send(n, 'timeupdate'); }, 0); return; }
    setTimeout(() => { send(n, 'seeking'); send(n, 'timeupdate'); send(n, 'seeked'); }, 0);
  }],
  ['volume', (m) => m.volume, (m, v, n) => { v = +v; if (!(v >= 0 && v <= 1)) throw problem('IndexSizeError', 'It must be between 0 and 1'); if (v === m.volume) return; m.volume = v; loudness(n, m); setTimeout(() => send(n, 'volumechange'), 0); }],
  ['muted', (m) => m.muted, (m, v, n) => { if (!!v === m.muted) return; m.muted = !!v; loudness(n, m); setTimeout(() => send(n, 'volumechange'), 0); }],
  ['playbackRate', (m) => m.rate, (m, v, n) => { m.rate = +v; setTimeout(() => send(n, 'ratechange'), 0); }], ['defaultPlaybackRate', () => 1, () => { }], ['preservesPitch', () => true, () => { }],
  ['duration', (m) => m.length], ['paused', (m) => m.paused], ['ended', (m) => m.ended], ['readyState', (m) => m.ready], ['error', (m) => m.error], ['seeking', (m) => m.goal >= 0], ['currentSrc', (m) => m.url], ['networkState', (m) => m.error ? 3 : m.url ? 1 : 0],
  ['buffered', (m) => m.source ? new TimeRanges(m.source._$all()) : upTo(m.ready ? m.length : 0)], ['seekable', (m) => m.source ? m.source._$seekable() : upTo(m.ready ? m.length : 0)], ['played', (m) => upTo(m.at)],
  ['srcObject', (m) => m.given?.[0] ?? null, (m, v, n) => {
    if (v !== null && !(v instanceof MediaSource) && !(v instanceof Blob)) throw new TypeError('This Browser cannot play that');
    if (m.given) URL.revokeObjectURL(m.given[1]);
    m.given = v && [v, URL.createObjectURL(v)];
    if (v) loadMedia(n, true); else if (m.source) { letGo(m); ask(ASK.MEDIA, join(n._$k, 'pause')); }
  }], ]) Object.defineProperty(Media.prototype, name, { get() { return get(mediaOf(this)); }, set(v) { set?.(mediaOf(this), v, this); }, configurable: true, enumerable: true });
// What could be read or heard besides. Nothing is shown of it, but players keep their own texts in it.
class TextTrackCue extends EventTarget { constructor(startTime = 0, endTime = 0, text = '') { super(); Object.assign(this, { id: '', startTime: +startTime, endTime: +endTime, text: String(text), pauseOnExit: false, track: null }); } }
class VTTCue extends TextTrackCue { region = null; vertical = ''; snapToLines = true; line = 'auto'; lineAlign = 'start'; position = 'auto'; positionAlign = 'auto'; size = 100; align = 'center'; }
class TextTrack extends EventTarget {
  constructor(kind = 'subtitles', label = '', language = '', mode = 'disabled') { super(); hide(this, { _$cues: new NodeList() }); Object.assign(this, { kind, label, language, id: '', mode, inBandMetadataTrackDispatchType: '', oncuechange: null }); }
  get cues() { return this.mode === 'disabled' ? null : this._$cues; } get activeCues() { return this.mode === 'disabled' ? null : new NodeList(); }
  addCue(c) { c.track?.removeCue(c); c.track = this; this._$cues.push(c); this._$cues.sort((a, b) => a.startTime - b.startTime); }
  removeCue(c) { const i = this._$cues.indexOf(c); if (i < 0) throw problem('NotFoundError', 'It is not in this track'); this._$cues.splice(i, 1); c.track = null; }
}
class TrackList extends EventTarget {
  constructor() { super(); hide(this, { _$own: [], _$n: 0 }); Object.assign(this, { onchange: null, onaddtrack: null, onremovetrack: null }); }
  get length() { return this._$n; } getTrackById(id) { return [...this].find((t) => t.id === id) ?? null; } [Symbol.iterator]() { return Array.from(this)[Symbol.iterator](); }
}
class TextTrackList extends TrackList { } class AudioTrackList extends TrackList { } class VideoTrackList extends TrackList { }
const listOfTracks = (n, i) => {
  if (!n._$tracks) hide(n, { _$tracks: [new TextTrackList(), new AudioTrackList(), new VideoTrackList()] });
  const l = n._$tracks[i], all = i ? [] : [...n._$c.filter((c) => c._$tag === 'track').map((c) => c.track), ...l._$own];
  for (let i = all.length; i < l._$n; i++) delete l[i];
  all.forEach((t, i) => Object.defineProperty(l, i, { value: t, configurable: true, enumerable: true }));
  l._$n = all.length;
  return l;
};
['textTracks', 'audioTracks', 'videoTracks'].forEach((name, i) => Object.defineProperty(Media.prototype, name, { get() { return listOfTracks(this, i); }, configurable: true, enumerable: true }));
const Track = kind('HTMLTrackElement', 'track');
reflect(Track, 'kind srclang label', 'default', '', 'src');
Object.defineProperty(Track.prototype, 'track', { get() { if (!this._$track) hide(this, { _$track: new TextTrack(this.kind || 'subtitles', this.label, this.srclang) }); return this._$track; }, configurable: true, enumerable: true });
hide(Track.prototype, { readyState: 0 });
const Video = kind('HTMLVideoElement', 'video', Media); kind('HTMLAudioElement', 'audio', Media);
reflect(Video, '', 'disablePictureInPicture', 'width height', 'poster');
hide(Video.prototype, { requestPictureInPicture() { return Promise.reject(problem('NotSupportedError', 'This Browser shows films only in their page')); } });
for (const [name, i] of [['videoWidth', 0], ['videoHeight', 1]]) Object.defineProperty(Video.prototype, name, { get() { return mediaOf(this).size[i]; }, configurable: true, enumerable: true });
const Details = kind('HTMLDetailsElement', 'details');
reflect(Details, 'name', 'open');
const Dialog = kind('HTMLDialogElement', 'dialog');
reflect(Dialog, '', 'open');
Object.assign(Dialog.prototype, { returnValue: '', show() { this.open = true; }, showModal() { this.open = true; }, close(v) { if (!this.open) return; this.open = false; if (v !== undefined) this.returnValue = v; send(this, 'close'); } });
const Table = kind('HTMLTableElement', 'table'), Row = kind('HTMLTableRowElement', 'tr');
Object.defineProperty(Table.prototype, 'rows', { get() { return this.getElementsByTagName('tr'); } });
Object.defineProperty(Table.prototype, 'tBodies', { get() { return this.getElementsByTagName('tbody'); } });
Object.defineProperty(Row.prototype, 'cells', { get() { return listOf(this._$c.filter((n) => /^t[dh]$/.test(n._$tag)), HTMLCollection); } });
Row.prototype.insertCell = function (at = -1) { const n = make('td'); this.insertBefore(n, at < 0 ? null : this.cells[at] ?? null); return n; };
Table.prototype.insertRow = function (at = -1) { const n = make('tr'); (this.tBodies[0] ?? this).insertBefore(n, at < 0 ? null : this.rows[at] ?? null); return n; };

// Forms.

const validity = { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
const formPart = (Kind) => {
  reflect(Kind, 'name placeholder autocomplete formAction=formaction formMethod=formmethod inputMode', 'disabled required readOnly');
  Object.defineProperty(Kind.prototype, 'form', { get() { const id = this._$a.get('form'); return id ? document.getElementById(id) : this.closest('form'); } });
  Object.defineProperty(Kind.prototype, 'labels', { get() { const own = this.id; return listOf(elementsBelow(document, (n) => n._$tag === 'label' && (own && n._$a.get('for') === own || n.contains(this)))); } });
  Object.defineProperty(Kind.prototype, 'validity', { get() {
    const valueMissing = this.required && !(this.type === 'checkbox' || this.type === 'radio' ? this.checked : this.value), customError = !!this._$wrong;
    return { ...validity, valueMissing, customError, valid: !valueMissing && !customError };
  } });
  Object.defineProperty(Kind.prototype, 'validationMessage', { get() { return this._$wrong || (this.validity.valid ? '' : 'Please fill in this field'); } });
  Object.defineProperty(Kind.prototype, 'willValidate', { get() { return !this.disabled; } });
  Object.assign(Kind.prototype, { checkValidity() { return this.validity.valid || (send(this, 'invalid', { cancelable: true }), false); }, setCustomValidity(t) { this._$wrong = String(t); } });
  Kind.prototype.reportValidity = function () { const ok = this.checkValidity(); if (!ok) ask(ASK.SAY, this.validationMessage); return ok; };
};
const Input = kind('HTMLInputElement', 'input');
formPart(Input);
reflect(Input, 'min max step pattern accept defaultValue=value alt', 'multiple defaultChecked=checked', 'size', 'src');
/** What was entered or set counts, not the attribute any more. */
const value = (Kind, first) => Object.defineProperty(Kind.prototype, 'value', { configurable: true, enumerable: true,
  get() { return this._$value ?? first(this); },
  set(v) { v = v === null ? '' : String(v); if (this._$value !== v) { this._$value = v; version++; dirty = true; } } });
value(Input, (n) => n._$a.get('value') ?? (/^(checkbox|radio)$/.test(n.type) ? 'on' : ''));
Object.defineProperty(Input.prototype, 'type', { get() { return (this._$a.get('type') || 'text').toLowerCase(); }, set(v) { this.setAttribute('type', v); }, configurable: true, enumerable: true });
Object.defineProperty(Input.prototype, 'checked', { configurable: true, enumerable: true,
  get() { return this._$checked ?? this._$a.has('checked'); },
  set(v) {
    if (v && this.type === 'radio') for (const o of group(this)) if (o !== this) o._$checked = false;
    this._$checked = !!v; version++; dirty = true;
  } });
Object.defineProperty(Input.prototype, 'valueAsNumber', { get() { return this.value === '' ? NaN : +this.value; }, set(v) { this.value = v; } });
Object.defineProperty(Input.prototype, 'files', { get() { return listOf([]); } });
Object.defineProperty(Input.prototype, 'list', { get() { return document.getElementById(this._$a.get('list') ?? ''); } });
const group = (n) => elementsBelow(n.form ?? n.getRootNode(), (o) => o._$tag === 'input' && o.type === 'radio' && o.name === n.name && o.form === n.form);
const TextArea = kind('HTMLTextAreaElement', 'textarea');
formPart(TextArea);
reflect(TextArea, 'wrap', '', 'rows cols');
value(TextArea, (n) => textOf(n));
Object.defineProperty(TextArea.prototype, 'type', { get() { return 'textarea'; } });
Object.defineProperty(TextArea.prototype, 'defaultValue', { get() { return textOf(this); }, set(v) { setText(this, v); } });
for (const Kind of [Input, TextArea]) Object.assign(Kind.prototype, { select() { }, setSelectionRange(a, b) { this.selectionStart = a; this.selectionEnd = b; }, setRangeText(t) { this.value += t; } });
for (const Kind of [Input, TextArea]) for (const p of ['selectionStart', 'selectionEnd']) Object.defineProperty(Kind.prototype, p, { get() { return this['_' + p] ?? this.value.length; }, set(v) { hide(this, { ['_' + p]: v }); }, configurable: true });
const Button = kind('HTMLButtonElement', 'button');
formPart(Button);
reflect(Button, 'value');
Object.defineProperty(Button.prototype, 'type', { get() { const t = (this._$a.get('type') ?? '').toLowerCase(); return /^(button|reset)$/.test(t) ? t : 'submit'; }, set(v) { this.setAttribute('type', v); } });
const Option = kind('HTMLOptionElement', 'option');
reflect(Option, 'label', 'disabled defaultSelected=selected');
Object.defineProperty(Option.prototype, 'value', { get() { return this._$a.get('value') ?? this.text; }, set(v) { this.setAttribute('value', v); } });
Object.defineProperty(Option.prototype, 'text', { get() { return textOf(this).trim().replace(/\s+/g, ' '); }, set(v) { setText(this, v); } });
Object.defineProperty(Option.prototype, 'index', { get() { return this.closest('select')?.options.indexOf(this) ?? 0; } });
Object.defineProperty(Option.prototype, 'selected', {
  get() { const s = this.closest('select'); return s && !s.multiple ? chosen(s) === this : this._$chosen ?? this._$a.has('selected'); },
  set(v) { const s = this.closest('select'); if (v && s && !s.multiple) for (const o of s.options) o._$chosen = false; this._$chosen = !!v; version++; dirty = true; } });
reflect(kind('HTMLOptGroupElement', 'optgroup'), 'label', 'disabled');
const Select = kind('HTMLSelectElement', 'select');
formPart(Select);
reflect(Select, '', 'multiple', 'size');
const chosen = (s) => { const all = elementsBelow(s, (n) => n._$tag === 'option'); return all.findLast((o) => o._$chosen ?? o._$a.has('selected')) ?? all.find((o) => !o.disabled) ?? null; };
const selectValues = {
  type: { get() { return this.multiple ? 'select-multiple' : 'select-one'; } },
  options: { get() { const l = listOf(elementsBelow(this, (n) => n._$tag === 'option'), HTMLCollection); hide(l, { selectedIndex: this.selectedIndex, add: (o, b) => this.add(o, b) }); return l; } },
  selectedOptions: { get() { return listOf(elementsBelow(this, (n) => n._$tag === 'option' && n.selected), HTMLCollection); } },
  selectedIndex: { get() { return elementsBelow(this, (n) => n._$tag === 'option').indexOf(chosen(this)); }, set(i) { const o = this.options[i]; if (o) o.selected = true; } },
  length: { get() { return this.options.length; }, set(n) { for (const o of this.options.slice(n)) detach(o); } },
  value: { get() { return chosen(this)?.value ?? ''; }, set(v) { const o = this.options.find((x) => x.value === String(v)); if (o) o.selected = true; } },
};
for (const k in selectValues) Object.defineProperty(Select.prototype, k, { ...selectValues[k], configurable: true, enumerable: true });
Select.prototype.add = function (o, before) { this.insertBefore(o, typeof before === 'number' ? this.options[before] ?? null : before ?? null); };
Select.prototype.item = function (i) { return this.options[i] ?? null; };
const Label = kind('HTMLLabelElement', 'label');
reflect(Label, 'htmlFor=for');
Object.defineProperty(Label.prototype, 'control', { get() { const id = this._$a.get('for'); return id !== undefined ? document.getElementById(id) : this.querySelector('input,select,textarea,button'); } });
reflect(kind('HTMLFieldSetElement', 'fieldset'), 'name', 'disabled');
const Form = kind('HTMLFormElement', 'form');
reflect(Form, 'name target enctype acceptCharset=accept-charset autocomplete', 'noValidate');
Object.defineProperty(Form.prototype, 'action', { get() { return absolute(this._$a.get('action') ?? ''); }, set(v) { this.setAttribute('action', v); } });
Object.defineProperty(Form.prototype, 'method', { get() { return /^post$/i.test(this._$a.get('method')) ? 'post' : 'get'; }, set(v) { this.setAttribute('method', v); } });
Object.defineProperty(Form.prototype, 'elements', { get() {
  const all = listOf(elementsBelow(this.isConnected ? document : this, (n) => /^(input|button|select|textarea|fieldset)$/.test(n._$tag) && (n.form ?? n.closest('form')) === this), HTMLCollection);
  for (const n of all) for (const k of [n.name, n.id]) if (k && !(k in all)) hide(all, { [k]: n });
  return all;
} });
Object.defineProperty(Form.prototype, 'length', { get() { return this.elements.length; } });
Object.assign(Form.prototype, {
  submit() { flush(); ask(ASK.SUBMIT, join(this._$k, '')); },
  requestSubmit(by) { if (this.reportValidity() && send(this, 'submit', { bubbles: true, cancelable: true, submitter: by ?? null }, SubmitEvent)) { flush(); ask(ASK.SUBMIT, join(this._$k, by?._$k ?? '')); } },
  reset() { if (!send(this, 'reset', { bubbles: true, cancelable: true })) return; for (const n of this.elements) { n._$value = n._$checked = undefined; if (n._$tag === 'select') for (const o of n.options) o._$chosen = undefined; } version++; dirty = true; },
  checkValidity() { return this.noValidate || this.elements.every((n) => n.checkValidity?.() ?? true); },
  reportValidity() { return this.noValidate || this.elements.every((n) => n.reportValidity?.() ?? true); },
});

const make = (tag, ns = HTML) => {
  if (ns !== HTML) return new SVGElement(tag);
  const Own = custom.get(tag);
  if (Own && !booting) { const n = attempt(() => new Own()); if (n) return n; }
  return new (Own ? HTMLElement : kinds[tag] ?? HTMLElement)(tag);
};
const upgrade = (n) => {
  const Own = custom.get(n._$tag);
  if (!Own || n._$custom) return;
  hide(n, { _$custom: true });
  upgrading = n;
  attempt(() => new Own());
  upgrading = null;
  for (const [k, v] of n._$a) n._$told(k, null, v);
};
const customElements = {
  define(name, Kind) {
    if (custom.has(name)) throw problem('NotSupportedError', `'${name}' is already defined`);
    custom.set(name, Kind); customNames.set(Kind, name);
    for (const n of elementsBelow(document, (n) => n._$tag === name)) { upgrade(n); attempt(() => n.connectedCallback?.()); }
    waitingFor.get(name)?.forEach((f) => f(Kind));
  },
  get: (name) => custom.get(name),
  getName: (Kind) => [...custom].find((c) => c[1] === Kind)?.[0] ?? null,
  whenDefined: (name) => custom.has(name) ? Promise.resolve(custom.get(name)) : new Promise((f) => waitingFor.set(name, [...(waitingFor.get(name) ?? []), f])),
  upgrade(root) { for (const n of [root, ...below(root)]) if (n._$tag) upgrade(n); },
};

// Addresses.

const special = { 'http:': '80', 'https:': '443', 'ws:': '80', 'wss:': '443', 'ftp:': '21', 'file:': '' };
const encode = (text, keep) => text.replace(keep, (c) => { try { return encodeURIComponent(c).replace(/[!'()*]/g, (x) => '%' + x.charCodeAt(0).toString(16).toUpperCase()); } catch { return '%EF%BF%BD'; } });
class URL {
  constructor(address, base) {
    const text = String(address).trim().replace(/[\t\n\r]/g, '');
    let m = /^([a-zA-Z][-+.\w]*:)(.*)$/s.exec(text);
    const from = base === undefined ? null : base instanceof URL ? base : new URL(base);
    hide(this, { _$user: '', _$pass: '', _$port: '', _$host: '', _$path: '', _$search: '', _$hash: '' });
    if (!m && !from) throw new TypeError(`Invalid URL: ${text.slice(0, 200)}`);
    let rest = m ? m[2] : text;
    hide(this, { _$protocol: m ? m[1].toLowerCase() : from._$protocol });
    const known = this._$protocol in special;
    if (known) rest = rest.replace(/^[^?#]*/, (p) => p.replaceAll('\\', '/'));
    const [, path, search = '', hash = ''] = /^([^?#]*)(\?[^#]*)?(#.*)?$/s.exec(rest);
    const authority = /^\/\/([^/]*)(.*)$/s.exec(m && known ? path.replace(/^\/*/, '//') : path);
    if (authority) {
      const a = /^(?:([^@:]*)(?::([^@]*))?@)?(\[[^\]]*\]|[^:]*)(?::(\d*))?$/.exec(authority[1]);
      if (!a || known && !a[3] && this._$protocol !== 'file:' || known && /[\s<>^|%]/.test(a[3])) throw new TypeError(`Invalid URL: ${text.slice(0, 200)}`);
      [this._$user, this._$pass, this._$host, this._$port] = [a[1] ?? '', a[2] ?? '', known ? a[3].toLowerCase() : a[3], a[4] && a[4] !== special[this._$protocol] ? String(+a[4]) : ''];
      this._$path = tidy(authority[2] || (known ? '/' : ''));
    } else if (m) this._$path = path;
    else {
      [this._$user, this._$pass, this._$host, this._$port] = [from._$user, from._$pass, from._$host, from._$port];
      this._$path = path === '' ? from._$path : tidy(path[0] === '/' ? path : from._$path.replace(/[^/]*$/, '') + path);
      if (path === '' && !search) this._$search = from._$search;
    }
    this._$path = encode(this._$path, /[^\x21\x23-\x3B\x3D\x40-\x5F\x61-\x7A\x7C\x7E]/gu);
    if (search) this.search = search;
    if (hash) this.hash = hash;
  }
  get href() { return this._$protocol + (this._$host || this._$protocol === 'file:' ? '//' + (this._$user ? this._$user + (this._$pass ? ':' + this._$pass : '') + '@' : '') + this.host : '') + this._$path + this._$search + this._$hash; }
  set href(v) { const u = new URL(v); for (const k of ['_$protocol', '_$user', '_$pass', '_$host', '_$port', '_$path', '_$search', '_$hash']) this[k] = u[k]; this._$params?._$read(this._$search); }
  get origin() { return this._$protocol in special && this._$protocol !== 'file:' ? `${this._$protocol}//${this.host}` : 'null'; }
  get protocol() { return this._$protocol; } set protocol(v) { this._$protocol = String(v).replace(/:.*/, '').toLowerCase() + ':'; }
  get host() { return this._$host + (this._$port ? ':' + this._$port : ''); } set host(v) { [, this._$host, this._$port = ''] = /^(\[[^\]]*\]|[^:/]*)(?::(\d+))?/.exec(v); }
  get hostname() { return this._$host; } set hostname(v) { this._$host = String(v).toLowerCase(); }
  get port() { return this._$port; } set port(v) { this._$port = String(v) === special[this._$protocol] ? '' : String(v); }
  get pathname() { return this._$path; } set pathname(v) { v = String(v); this._$path = encode(tidy(v[0] === '/' ? v : '/' + v), /[^\x21\x24-\x3B\x3D\x40-\x5F\x61-\x7A\x7C\x7E]/gu); }
  get search() { return this._$search; }
  set search(v) { v = String(v).replace(/^\?/, ''); this._$search = v ? '?' + encode(v, /[^\x21\x24-\x26\x28-\x3B\x3D\x3F-\x7E]/gu) : ''; this._$params?._$read(this._$search); }
  get hash() { return this._$hash; } set hash(v) { v = String(v).replace(/^#/, ''); this._$hash = v ? '#' + encode(v, /[^\x21\x23-\x3B\x3D\x3F-\x5F\x61-\x7E]/gu) : ''; }
  get username() { return this._$user; } set username(v) { this._$user = encodeURIComponent(v); }
  get password() { return this._$pass; } set password(v) { this._$pass = encodeURIComponent(v); }
  get searchParams() { if (!this._$params) { hide(this, { _$params: new URLSearchParams(this._$search) }); hide(this._$params, { _$url: this }); } return this._$params; }
  toString() { return this.href; }
  toJSON() { return this.href; }
  static canParse(a, b) { try { new URL(a, b); return true; } catch { return false; } }
  static parse(a, b) { try { return new URL(a, b); } catch { return null; } }
  static createObjectURL(b) { const url = `blob:${here.origin}/${g.crypto.randomUUID()}`; blobs.set(url, b); return url; }
  static revokeObjectURL() { }
}
const tidy = (path) => {
  const out = [], parts = path.split('/');
  parts.forEach((p, i) => {
    const plain = p.replace(/%2e/gi, '.');
    if (plain === '..') { if (out.length > 1) out.pop(); if (i === parts.length - 1) out.push(''); } else if (plain === '.') { if (i === parts.length - 1) out.push(''); } else out.push(p);
  });
  return out.join('/');
};
const plus = (t) => encodeURIComponent(String(t).toWellFormed()).replace(/%20/g, '+').replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase());
const unplus = (t) => { t = t.replaceAll('+', ' '); try { return decodeURIComponent(t); } catch { return t; } };
class URLSearchParams {
  constructor(from = '') {
    hide(this, { _$l: [] });
    if (typeof from === 'object' && from !== null) for (const [k, v] of from[Symbol.iterator] ? from : Object.entries(from)) this._$l.push([String(k), String(v)]);
    else this._$read(String(from));
  }
  _$read(t) { this._$l = t.replace(/^\?/, '').split('&').filter(Boolean).map((p) => { const i = p.indexOf('='); return i < 0 ? [unplus(p), ''] : [unplus(p.slice(0, i)), unplus(p.slice(i + 1))]; }); }
  _$done() { if (this._$url) { const t = this.toString(); this._$url._$search = t ? '?' + t : ''; } }
  append(k, v) { this._$l.push([String(k), String(v)]); this._$done(); }
  delete(k) { this._$l = this._$l.filter((p) => p[0] !== k); this._$done(); }
  get(k) { return this._$l.find((p) => p[0] === k)?.[1] ?? null; }
  getAll(k) { return this._$l.filter((p) => p[0] === k).map((p) => p[1]); }
  has(k) { return this._$l.some((p) => p[0] === k); }
  set(k, v) { const i = this._$l.findIndex((p) => p[0] === k); if (i < 0) this._$l.push([String(k), String(v)]); else { this._$l[i][1] = String(v); this._$l = this._$l.filter((p, j) => j <= i || p[0] !== k); } this._$done(); }
  sort() { this._$l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this._$done(); }
  get size() { return this._$l.length; }
  forEach(f, self) { for (const [k, v] of this._$l) f.call(self, v, k, this); }
  *entries() { for (const p of this._$l) yield [...p]; } *keys() { for (const p of this._$l) yield p[0]; } *values() { for (const p of this._$l) yield p[1]; }
  [Symbol.iterator]() { return this.entries(); }
  toString() { return this._$l.map(([k, v]) => `${plus(k)}=${plus(v)}`).join('&'); }
}
let here = null;
const documentUrl = () => here?.href ?? 'about:blank';
const baseUrl = () => { const b = bases.some((b) => b.isConnected) ? document.querySelector('base[href]') : null; try { const to = b ? new URL(b._$a.get('href'), here) : here; return !b || allowed('base', to.href) ? to : here; } catch { return here; } };
const absolute = (a) => { try { return new URL(a, baseUrl()).href; } catch { return String(a); } };

/** `replace`: true for the same entry of the history, 2 for a tab of its own. */
const open = (address, replace) => {
  let to;
  try { to = new URL(address, baseUrl()); } catch { throw problem('SyntaxError', `'${address}' is not a valid address`); }
  if (to._$protocol === 'javascript:') return void runLink(to.href);
  if (!(replace > 1) && to.href.split('#')[0] === here.href.split('#')[0] && to._$hash) return toHash(to, replace);
  ask(ASK.OPEN, join(to.href, +replace));
};
const runLink = (href) => { const text = decodeURIComponent(href.slice(11)); if (allowed('handler', text)) runText(text); };
const toHash = (to, replace) => {
  const oldURL = here.href;
  if (to.href === oldURL) return;
  step(null, to, replace);
  ask(ASK.SCROLL, join(document.getElementById(decodeURIComponent(to._$hash.slice(1)))?._$k ?? '', ''));
  setTimeout(() => { send(g, 'popstate', { state: null }, PopStateEvent); send(g, 'hashchange', { oldURL, newURL: here.href }, HashChangeEvent); }, 0);
};
class Location {
  assign(a) { open(a, false); } replace(a) { open(a, true); } reload() { ask(ASK.OPEN, join(here.href, 1)); }
  toString() { return here.href; }
  get ancestorOrigins() { return []; }
}
for (const p of ['href', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin']) Object.defineProperty(Location.prototype, p, { enumerable: true, get() { return here[p]; }, set(v) { if (p === 'href') return open(v, false); const u = new URL(here.href); u[p] = v; open(u.href, false); } });
const location = new Location();

const steps = [{ state: null, url: null }];
let at = 0;
const step = (state, url, replace) => {
  here = url;
  if (replace) steps[at] = { state, url }; else { steps.length = ++at; steps.push({ state, url }); }
  ask(ASK.STEP, join(url.href, at, replace ? 1 : 0));
};
class History {
  get length() { return steps.length; } get state() { return steps[at].state; }
  get scrollRestoration() { return 'auto'; } set scrollRestoration(v) { }
  _$change(state, address, replace) {
    const url = address === undefined || address === null ? here : new URL(address, baseUrl());
    if (url.origin !== here.origin) throw problem('SecurityError', 'This address is of another site');
    step(state === undefined ? null : state, url, replace);
  }
  pushState(state, _, address) { this._$change(state, address, false); }
  replaceState(state, _, address) { this._$change(state, address, true); }
  go(n = 0) { ask(ASK.GO, String(n | 0)); } back() { this.go(-1); } forward() { this.go(1); }
}

// The document.

class DocumentType extends Node { get _$kindType() { return 10; } get _$kindName() { return 'html'; } get name() { return 'html'; } publicId = ''; systemId = ''; _$copy() { return new DocumentType(); } }
let ids = null, idsAt = -1, active = null;
class Document extends Node {
  get _$kindType() { return 9; }
  get _$kindName() { return '#document'; }
  get documentElement() { return this._$c.find((n) => n.nodeType === 1) ?? null; }
  get doctype() { return this._$c.find((n) => n.nodeType === 10) ?? null; }
  get head() { return this.documentElement?._$c.find((n) => n._$tag === 'head') ?? null; }
  get body() { return this.documentElement?._$c.find((n) => n._$tag === 'body') ?? null; }
  set body(n) { const old = this.body; if (old) old.replaceWith(n); else this.documentElement.appendChild(n); }
  get title() { return (this.querySelector('title')?.textContent ?? '').trim().replace(/\s+/g, ' '); }
  set title(v) { let t = this.querySelector('title'); if (!t) this.head.appendChild(t = make('title')); t.textContent = v; }
  getElementById(id) {
    if (this !== document) return elementsBelow(this, (n) => n._$a.get('id') === String(id), true)[0] ?? null;
    if (idsAt !== version) {
      ids = new Map(); idsAt = version;
      for (const n of elementsBelow(this, (n) => n._$a.has('id'))) if (!ids.has(n._$a.get('id'))) ids.set(n._$a.get('id'), n);
    }
    return ids.get(String(id)) ?? null;
  }
  getElementsByName(name) { return listOf(elementsBelow(this, (n) => n._$a.get('name') === String(name))); }
  createElement(tag) {
    tag = String(tag).toLowerCase();
    if (!/^[\p{L}_:][^\s/>\0]*$/u.test(tag)) throw problem('InvalidCharacterError', `'${tag}' is not a valid name`);
    const n = make(tag);
    if (tag === 'script') n._$made = true;
    return n;
  }
  createElementNS(ns, tag) { return ns === HTML || !ns ? this.createElement(tag) : new SVGElement(String(tag)); }
  createTextNode(t) { return new Text(String(t)); }
  createComment(t) { return new Comment(String(t)); }
  createDocumentFragment() { return new DocumentFragment(); }
  createAttribute(k) { return new Attr(null, String(k).toLowerCase()); }
  createEvent(kind) { const Kind = { customevent: CustomEvent, mouseevent: MouseEvent, mouseevents: MouseEvent, uievent: UIEvent, keyboardevent: KeyboardEvent }[String(kind).toLowerCase()] ?? Event; return new Kind(''); }
  createRange() { return new Range(); }
  createTreeWalker(root, show = -1, filter = null) { return new TreeWalker(root, show, filter); }
  createNodeIterator(root, show = -1, filter = null) { return new TreeWalker(root, show, filter); }
  importNode(n, deep) { return n.cloneNode(deep); }
  adoptNode(n) { detach(n); return n; }
  get activeElement() { return active?.isConnected ? active : this.body; }
  hasFocus() { return true; }
  get cookie() { return this === document ? ask(ASK.COOKIES, '') ?? '' : ''; }
  set cookie(v) { if (this === document) ask(ASK.SET_COOKIE, cut(v)); }
  get URL() { return documentUrl(); } get documentURI() { return documentUrl(); }
  get baseURI() { return baseUrl()?.href ?? 'about:blank'; }
  get domain() { return here?.hostname ?? ''; } set domain(v) { }
  get location() { return location; } set location(v) { open(v, false); }
  get defaultView() { return this === document ? g : null; }
  get scripts() { return this.getElementsByTagName('script'); } get forms() { return this.getElementsByTagName('form'); }
  get all() { return this === document ? everything : undefined; }
  get images() { return this.getElementsByTagName('img'); } get links() { return this.querySelectorAll('a[href]'); }
  get styleSheets() { return this.querySelectorAll('style').map((s) => s.sheet); }
  get scrollingElement() { return this.documentElement; }
  get currentScript() { return current; }
  get fonts() { return { ready: Promise.resolve(), load: () => Promise.resolve([]), check: () => true, add() { }, addEventListener() { }, forEach() { }, status: 'loaded' }; }
  get implementation() { return { hasFeature: () => true, createHTMLDocument: (t) => { const d = parsed('<html><head><title></title></head><body></body></html>'); if (t) d.title = t; return d; },
    createDocument: (ns, name) => { const d = new XMLDocument(); if (name) d.appendChild(new Element(String(name), ns || null)); return d; }, createDocumentType: () => new DocumentType() }; }
  write(...t) { this._$write(t.join('')); } writeln(...t) { this._$write(t.join('') + '\n'); }
  _$write(html) {
    const nodes = read(html), place = current && current.isConnected ? current : null;
    for (const n of nodes) for (const s of [n, ...below(n)]) if (s._$tag === 'script') { s._$started = false; s._$own = true; }
    if (place) place.after(...nodes); else this.body?.append(...nodes);
  }
  open() { return this; } close() { }
  execCommand() { return false; } queryCommandSupported() { return false; }
  elementFromPoint(x, y) { let best = null; for (const [k, b] of boxes) if (x + scroll.x >= b[0] && y + scroll.y >= b[1] && x + scroll.x < b[0] + b[2] && y + scroll.y < b[1] + b[3]) best = byKey.get(k) ?? best; return best ?? this.documentElement; }
  elementsFromPoint(x, y) { return [this.elementFromPoint(x, y)]; }
  getSelection() { return g.getSelection(); }
  exitFullscreen() { return Promise.resolve(); }
  hasStorageAccess() { return Promise.resolve(false); }
  _$copy() { return new Document(); }
}
for (const [name, p] of Object.entries(Object.getOwnPropertyDescriptors(Element.prototype))) if (/^on[a-z]+$/.test(name)) Object.defineProperty(Document.prototype, name, p);
asParent(Document);
Object.assign(Document.prototype, { compatMode: 'CSS1Compat', characterSet: 'UTF-8', charset: 'UTF-8', contentType: 'text/html', visibilityState: 'visible', hidden: false, referrer: '', designMode: 'off', fullscreenElement: null, readyState: 'loading', lastModified: '' });
class HTMLDocument extends Document { }
const document = new HTMLDocument();
class HTMLAllCollection extends HTMLCollection { }
delete everything.length; delete everything.name;
Object.setPrototypeOf(everything, new Proxy(HTMLAllCollection.prototype, { get(o, k) {
  if (k === 'constructor' || k === Symbol.toStringTag) return o[k];
  const all = document.getElementsByTagName('*'), v = all[k];
  return typeof v === 'function' ? v.bind(all) : v ?? (typeof k === 'string' ? all.namedItem(k) ?? undefined : v);
} }));

const parsed = (html) => { const d = new HTMLDocument(); for (const n of build(new Parts(ask(ASK.PARSE, html) ?? ''), false)) { n._$p = d; d._$c.push(n); } complete(d); return d; };
/** Pages often leave out `head` and `body`. */
const complete = (d) => {
  let root = d.documentElement;
  if (!root) { root = make('html'); root._$p = d; d._$c.push(root); }
  const add = (tag, at, what) => { const n = make(tag); n._$p = root; for (const c of what) { root._$c.splice(root._$c.indexOf(c), 1); c._$p = n; n._$c.push(c); } root._$c.splice(at, 0, n); return n; };
  if (!d.body) add('body', root._$c.length, root._$c.filter((n) => n._$tag !== 'head' && !/^(title|meta|link|style|script|base|noscript|template)$/.test(n._$tag)));
  if (!d.head) add('head', 0, root._$c.slice(0, root._$c.indexOf(d.body)));
  for (const n of root._$c.filter((n) => n !== d.head && n !== d.body && n.nodeType === 1)) { root._$c.splice(root._$c.indexOf(n), 1); n._$p = d.body; d.body._$c.push(n); }
};
adopts(Document);
class XMLDocument extends Document { _$copy() { return new XMLDocument(); } }
hide(XMLDocument.prototype, { contentType: 'application/xml' });
const XML_PIECE = /<\?([^\s?]+)\s*([^]*?)\?>|<!--([^]*?)-->|<!\[CDATA\[([^]*?)\]\]>|<!DOCTYPE(?:[^[>"']|"[^"]*"|'[^']*'|\[[^\]]*\])*>|<\/([^\s>]+)\s*>|<([^\s/>!?][^\s/>]*)((?:\s+[^\s=/>]+\s*=\s*(?:"[^"<]*"|'[^'<]*'))*)\s*(\/?)>|[^<]+/y;
const XML_SIGNS = { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" };
/** Exact, unlike HTML: names keep their form, all that opens is closed. Other than in HTML, a fault is the end. */
const parsedXml = (text) => {
  const d = new XMLDocument(), wrong = (why) => { throw new SyntaxError(why); };
  const plain = (t) => t.replace(/\r\n?/g, '\n').replace(/&([^;\s&]*);?/g, (all, name) => {
    const code = /^#x[\da-f]+$/i.test(name) ? parseInt(name.slice(2), 16) : /^#\d+$/.test(name) ? +name.slice(1) : 0;
    return all.endsWith(';') && (XML_SIGNS[name] ?? (code > 0 && code < 0x110000 ? String.fromCodePoint(code) : null)) || wrong(`'${all}' is not known`);
  });
  const add = (to, n) => { n._$p = to; to._$c.push(n); };
  try {
    text = text.replace(/^\uFEFF/, '');
    // Those that are open, with what their prefixes mean.
    const open = [[d, { xml: 'http://www.w3.org/XML/1998/namespace', '': null }]];
    XML_PIECE.lastIndex = 0;
    while (XML_PIECE.lastIndex < text.length) {
      const [to, names] = open.at(-1), at = XML_PIECE.lastIndex, m = XML_PIECE.exec(text) ?? wrong(`not XML at ${text.slice(at, at + 30)}`);
      if (m[1]) { if (m[1] !== 'xml') { const n = new ProcessingInstruction(m[2]); n.target = m[1]; add(to, n); } }
      else if (m[3] !== undefined) add(to, new Comment(m[3]));
      else if (m[4] !== undefined && to !== d) add(to, new CDATASection(m[4]));
      else if (m[5]) { if (to === d || to._$tag !== m[5]) wrong(`${m[5]} is closed, but not open`); open.pop(); }
      else if (m[6]) {
        if (to === d && d.documentElement) wrong('more than one root');
        const attrs = [...m[7].matchAll(/([^\s=]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)].map((a) => [a[1], plain(a[2] ?? a[3])]);
        let mine = names;
        for (const [k, v] of attrs) if (k === 'xmlns' || k.startsWith('xmlns:')) mine = { ...mine, [k.slice(6)]: v || null };
        const colon = m[6].indexOf(':'), prefix = m[6].slice(0, Math.max(colon, 0)), ns = mine[prefix];
        if (ns === undefined) wrong(`the prefix ${prefix} is not known`);
        const n = ns === HTML && !prefix ? make(m[6]) : ns === SVG && !prefix ? new SVGElement(m[6]) : new Element(m[6], ns);
        if (prefix) hide(n, { _$prefix: prefix });
        for (const [k, v] of attrs) { if (n._$a.has(k)) wrong(`${k} is there twice`); n._$a.set(k, v); }
        add(to, n);
        if (!m[8]) open.push([n, mine]);
      } else if (m[0][0] !== '<') { if (to !== d) add(to, new Text(plain(m[0]))); else if (m[0].trim()) wrong('text outside of the root'); }
    }
    if (open.length > 1) wrong(`${open.at(-1)[0]._$tag} is not closed`);
    if (!d.documentElement) wrong('no root');
  } catch (e) {
    const n = new Element('parsererror', 'http://www.mozilla.org/newlayout/xml/parsererror.xml');
    d._$c = [];
    add(d, n); add(n, new Text(`XML Parsing Error: ${e.message}`));
  }
  return d;
};
const isXml = (type) => /^(text|application)\/xml\b|\+xml\b/i.test(type);
class DOMParser { parseFromString(t, type = 'text/html') { return isXml(type) ? parsedXml(String(t)) : parsed(String(t)); } }
class XMLSerializer { serializeToString(n) { return n.nodeType === 9 ? outer(n.documentElement) : outer(n); } }

class TreeWalker {
  constructor(root, show, filter) { this.root = this.currentNode = root; hide(this, { _$show: show, _$f: typeof filter === 'function' ? filter : filter?.acceptNode?.bind(filter) }); }
  _$ok(n) { return (this._$show >>> (n.nodeType - 1) & 1) === 1 && (!this._$f || this._$f(n) === 1); }
  _$next(n) { if (n._$c?.length) return n._$c[0]; for (; n && n !== this.root; n = n._$p) { const s = n.nextSibling; if (s) return s; } return null; }
  nextNode() { for (let n = this._$next(this.currentNode); n; n = this._$next(n)) if (this._$ok(n)) return this.currentNode = n; return null; }
  previousNode() { let last = null; for (const n of below(this.root)) { if (n === this.currentNode) break; if (this._$ok(n)) last = n; } if (last) this.currentNode = last; return last; }
  parentNode() { const n = this.currentNode._$p; return n && n !== this.root._$p ? this.currentNode = n : null; }
  firstChild() { const n = this.currentNode._$c.find((c) => this._$ok(c)); return n ? this.currentNode = n : null; }
  nextSibling() { for (let n = this.currentNode.nextSibling; n; n = n.nextSibling) if (this._$ok(n)) return this.currentNode = n; return null; }
}
const NodeFilter = { SHOW_ALL: -1, SHOW_ELEMENT: 1, SHOW_TEXT: 4, SHOW_COMMENT: 128, FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3 };
class Range {
  startContainer = document; endContainer = document; startOffset = 0; endOffset = 0; collapsed = true;
  get commonAncestorContainer() { return this.startContainer; }
  createContextualFragment(html) { const f = new DocumentFragment(); for (const n of read(html)) { for (const s of [n, ...below(n)]) s._$started = false; f.appendChild(n); } return f; }
  selectNode(n) { this.startContainer = this.endContainer = n; } selectNodeContents(n) { this.selectNode(n); }
  setStart(n, o) { this.startContainer = n; this.startOffset = o; } setEnd(n, o) { this.endContainer = n; this.endOffset = o; }
  setStartBefore() { } setStartAfter() { } setEndBefore() { } setEndAfter() { } collapse() { } deleteContents() { } detach() { } cloneRange() { return new Range(); }
  insertNode(n) { this.startContainer.appendChild(n); }
  getBoundingClientRect() { return this.startContainer.getBoundingClientRect?.() ?? new DOMRect(); } getClientRects() { return []; } toString() { return ''; }
}

// Scripts of the page.

let current = null;
const later = [];
const isScript = (n) => { const t = (n._$a.get('type') ?? '').trim().toLowerCase(); return t === '' || t === 'module' || /^(text|application)\/(x-)?(java|ecma)script$/.test(t); };
const runText = (text, name = documentUrl(), module = false) => {
  try {
    const result = run(text, name, module);
    if (module) Promise.resolve(result).catch(fault);
    return result;
  } catch (e) { fault(e); }
};
/** Short names of modules, which the page explains itself. */
const readNames = (text) => {
  try {
    const list = Object.entries(JSON.parse(text).imports ?? {}).map(([name, at]) => [name, absolute(at)]);
    ask(ASK.NAMES, list.flat().map(cut).join('\0'));
  } catch (e) { fault(e); }
};
const startScript = (n) => {
  if (!n._$started && n._$a.get('type') === 'importmap') { n._$started = true; return readNames(textOf(n)); }
  if (n._$started || !isScript(n)) return;
  const src = n._$a.get('src'), module = /^module$/i.test(n._$a.get('type')?.trim());
  if (src === undefined && !n._$c.length || !module && n._$a.has('nomodule')) return;
  n._$started = true;
  if (src === undefined) return allowed('text', textOf(n), n.nonce) ? runScript(n, textOf(n), documentUrl(), module) : undefined;
  const url = absolute(src);
  if (!allowed('script', url, n.nonce, !n._$own)) return void setTimeout(() => send(n, 'error'), 0);
  ask(ASK.WANT, url);
  // One that a script adds does not hold up the script.
  if (booting || later.running) runNow(n, url, module); else later.push([n, url, module]);
};
const runNow = (n, url, module) => {
  const text = ask(ASK.SCRIPT, url);
  if (text === null) { log('script not loaded:', url); return void send(n, 'error'); }
  runScript(n, text, url, module);
  send(n, 'load');
};
const runScript = (n, text, name, module) => {
  const before = current;
  current = module ? null : n;
  runText(text, name, module);
  current = before;
};
const runLater = () => { later.running = true; try { for (let i = 0; later.length && i < 50; i++) runNow(...later.shift()); } finally { later.running = false; } };

// Time.

const timers = new Map();
let nextTimer = 1, nesting = 0;
const addTimer = (f, ms, args, every) => {
  // Endless chains of short timers must not take the whole processor.
  const wait = Math.max(+ms || 0, nesting > 4 || every ? 4 : 0), id = nextTimer++;
  timers.set(id, { f, args, due: now() + wait, every: every ? wait : 0, depth: nesting + 1, id });
  return id;
};
const setTimeout = (f, ms, ...args) => addTimer(f, ms, args, false);
const setInterval = (f, ms, ...args) => addTimer(f, ms, args, true);
const clearTimeout = (id) => { timers.delete(+id); };
const frame = (f) => addTimer(() => f(now()), 33, [], false);
const runTimers = () => {
  runLater();
  const start = now();
  const due = [...timers.values()].filter((t) => t.due <= start).sort((a, b) => a.due - b.due || a.id - b.id);
  for (const t of due) {
    // The rest comes next time: what has arrived must not wait for long.
    if (now() - start > 50) break;
    if (!timers.has(t.id)) continue;
    if (t.every) t.due = now() + t.every; else timers.delete(t.id);
    nesting = t.depth;
    try { if (typeof t.f === 'function') t.f.apply(g, t.args); else if (allowed('eval')) runText(String(t.f)); } catch (e) { fault(e); }
    nesting = 0;
  }
};
const untilNext = () => {
  if (later.length) return '0';
  let next = Infinity;
  for (const t of timers.values()) next = Math.min(next, t.due);
  return next === Infinity ? '' : String(Math.max(0, Math.ceil(next - now())));
};

// Loading.

const asked = new Map();
let nextAsk = 1;
class Headers {
  constructor(from) { hide(this, { _$m: new Map() }); if (from) for (const [k, v] of from instanceof Headers ? from._$m : from[Symbol.iterator] ? from : Object.entries(from)) this.append(k, v); }
  append(k, v) { k = String(k).toLowerCase(); this._$m.set(k, this._$m.has(k) ? `${this._$m.get(k)}, ${v}` : String(v)); }
  set(k, v) { this._$m.set(String(k).toLowerCase(), String(v)); }
  get(k) { return this._$m.get(String(k).toLowerCase()) ?? null; }
  has(k) { return this._$m.has(String(k).toLowerCase()); } delete(k) { this._$m.delete(String(k).toLowerCase()); }
  forEach(f, self) { for (const [k, v] of this._$m) f.call(self, v, k, this); }
  entries() { return this._$m.entries(); } keys() { return this._$m.keys(); } values() { return this._$m.values(); } [Symbol.iterator]() { return this._$m.entries(); }
  getSetCookie() { return []; }
}
/** Data is kept as a text or as bytes. */
const viewOf = (b) => b instanceof Uint8Array ? b : b instanceof ArrayBuffer ? new Uint8Array(b) : new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
const isBinary = (b) => b instanceof ArrayBuffer || ArrayBuffer.isView(b);
const asBytes = (d) => typeof d === 'string' ? bytes(2, d.toWellFormed()) : d;
const asText = (d) => typeof d === 'string' ? d : bytes(3, d).replace(/^\uFEFF/, '');
/** Of several parts: texts, bytes and blobs. */
const gather = (parts) => {
  parts = parts.map((p) => p instanceof Blob ? p._$d : isBinary(p) ? viewOf(p) : String(p));
  if (parts.every((p) => typeof p === 'string')) return parts.join('');
  parts = parts.map(asBytes);
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) { out.set(p, at); at += p.length; }
  return out;
};
class Blob {
  constructor(parts = [], o = {}) { hide(this, { _$d: gather([...parts]) }); this.type = String(o?.type ?? '').toLowerCase(); }
  get size() { return asBytes(this._$d).length; }
  text() { return Promise.resolve(asText(this._$d)); } arrayBuffer() { return Promise.resolve(asBytes(this._$d).slice().buffer); } bytes() { return Promise.resolve(asBytes(this._$d).slice()); }
  slice(a, b, type) { return new Blob([asBytes(this._$d).slice(a, b)], { type }); } stream() { return streamOf(this._$d); }
}
class File extends Blob { constructor(p, name, o) { super(p, o); this.name = String(name); this.lastModified = o?.lastModified ?? Date.now(); } }
const blobs = new Map();
class FormData {
  constructor(form, by) {
    hide(this, { _$l: [] });
    for (const n of form?.elements ?? []) {
      if (!n.name || n.disabled || n._$tag === 'fieldset') continue;
      if (/^(checkbox|radio)$/.test(n.type) && !n.checked || /^(button|reset|submit|image|file)$/.test(n.type) && n !== by) continue;
      if (n._$tag === 'select') for (const o of n.selectedOptions) this.append(n.name, o.value); else this.append(n.name, n.value);
    }
  }
}
const entry = (k, v, name) => [String(k), v instanceof Blob ? v instanceof File && name === undefined ? v : new File([v], name ?? 'blob', { type: v.type }) : String(v)];
hide(FormData.prototype, {
  append(k, v, name) { this._$l.push(entry(k, v, name)); },
  set(k, v, name) { const i = this._$l.findIndex((p) => p[0] === String(k)); if (i < 0) return this.append(k, v, name); this._$l[i] = entry(k, v, name); this._$l = this._$l.filter((p, j) => j <= i || p[0] !== String(k)); },
});
for (const k of ['delete', 'get', 'getAll', 'has', 'forEach', 'entries', 'keys', 'values', '_$done']) hide(FormData.prototype, { [k]: URLSearchParams.prototype[k] });
FormData.prototype[Symbol.iterator] = FormData.prototype.entries;
/** What is sent, and its kind. */
const bodyOf = (b) => {
  if (b === undefined || b === null) return ['', ''];
  if (b instanceof URLSearchParams) return [b.toString(), 'application/x-www-form-urlencoded;charset=UTF-8'];
  if (b instanceof FormData) {
    const line = '----vayra' + g.crypto.randomUUID().replaceAll('-', ''), q = (t) => t.replace(/\r?\n/g, '%0D%0A').replaceAll('"', '%22');
    const part = ([k, v]) => v instanceof Blob ? [`--${line}\r\nContent-Disposition: form-data; name="${q(k)}"; filename="${q(v.name)}"\r\nContent-Type: ${v.type || 'application/octet-stream'}\r\n\r\n`, v, '\r\n'] : [`--${line}\r\nContent-Disposition: form-data; name="${q(k)}"\r\n\r\n${v}\r\n`];
    return [gather([...b._$l.flatMap(part), `--${line}--\r\n`]), `multipart/form-data; boundary=${line}`];
  }
  if (b instanceof Blob) return [b._$d, b.type];
  if (isBinary(b)) return [viewOf(b).slice(), ''];
  return [String(b), 'text/plain;charset=UTF-8'];
};
/** `done(null)`: nothing came, or it is not for this page. */
const load = (method, url, headers, body, credentials, done) => {
  const id = nextAsk++;
  asked.set(id, done);
  ask(ASK.FETCH, join(id, method, url, credentials, headers.length, ...headers.flat()) + (typeof body === 'string' ? '\0t\0' + body : '\0b\0' + bytes(1, body)));
  return () => asked.delete(id);
};
class Request {
  constructor(input, o = {}) {
    const from = input instanceof Request ? input : null;
    this.url = from ? from.url : absolute(input);
    this.method = String(o?.method ?? from?.method ?? 'GET').toUpperCase();
    this.headers = new Headers(o?.headers ?? from?.headers);
    this.credentials = String(o?.credentials ?? from?.credentials ?? 'same-origin');
    if (!/^(omit|same-origin|include)$/.test(this.credentials)) throw new TypeError(`'${this.credentials}' is not a way to send cookies`);
    this.mode = o?.mode ?? from?.mode ?? 'cors';
    this.signal = o?.signal ?? from?.signal ?? new AbortController().signal;
    this.cache = 'default'; this.redirect = o?.redirect ?? 'follow'; this.referrer = '';
    hide(this, { _$body: o?.body ?? from?._$body });
  }
  clone() { return new Request(this); }
}
const bodyMethods = {
  text() { this.bodyUsed = true; return Promise.resolve(asText(this._$data)); },
  json() { this.bodyUsed = true; return new Promise((f) => f(JSON.parse(asText(this._$data)))); },
  arrayBuffer() { this.bodyUsed = true; return Promise.resolve(asBytes(this._$data).slice().buffer); },
  bytes() { this.bodyUsed = true; return Promise.resolve(asBytes(this._$data).slice()); },
  blob() { this.bodyUsed = true; return Promise.resolve(new Blob([this._$data], { type: this.headers.get('content-type') ?? '' })); },
  formData() { this.bodyUsed = true; return Promise.resolve(new URLSearchParams(asText(this._$data))); },
};
const streamOf = (data) => new ReadableStream({ start(c) { c.enqueue(asBytes(data).slice()); c.close(); } });
class Response {
  constructor(body, o = {}) {
    this.status = o?.status ?? 200; this.ok = this.status >= 200 && this.status < 300; this.statusText = o?.statusText ?? '';
    this.headers = new Headers(o?.headers); this.url = o?.url ?? ''; this.redirected = false; this.type = 'basic'; this.bodyUsed = false;
    hide(this, { _$data: bodyOf(body)[0] });
  }
  get body() { return streamOf(this._$data); }
  clone() { return new Response(this._$data, this); }
  static json(v, o) { return new Response(JSON.stringify(v), { ...o, headers: { 'content-type': 'application/json' } }); }
  static error() { return new Response('', { status: 0 }); }
}
hide(Response.prototype, bodyMethods);
class ReadableStream {
  constructor(source = {}) { const q = [], c = { enqueue: (x) => q.push(x), close() { }, error() { }, desiredSize: 1 }; hide(this, { _$q: q }); this.locked = false; source.start?.(c); }
  getReader() { this.locked = true; const q = this._$q; return { read: async () => q.length ? { value: q.shift(), done: false } : { value: undefined, done: true }, cancel: async () => { }, releaseLock() { }, closed: Promise.resolve() }; }
  async *[Symbol.asyncIterator]() { while (this._$q.length) yield this._$q.shift(); }
  cancel() { return Promise.resolve(); }
}
const fetch = (input, options) => new Promise((resolve, reject) => {
  const r = new Request(input, options), [body, type] = bodyOf(r._$body);
  if (type && !r.headers.has('content-type')) r.headers.set('content-type', type);
  if (r.signal.aborted) return reject(r.signal.reason);
  if (/^data:/i.test(r.url) && !allowed('connect', r.url.slice(0, 100))) return reject(new TypeError('Failed to fetch'));
  if (/^blob:/i.test(r.url)) { const b = blobs.get(r.url); return b ? resolve(new Response(b, { headers: { 'content-type': b.type } })) : reject(new TypeError('Failed to fetch')); }
  if (/^data:/i.test(r.url)) { const [, head, data] = /^data:([^,]*),(.*)$/s.exec(r.url) ?? [, '', '']; return resolve(new Response(/;base64$/.test(head) ? bytes(0, atob(data)) : decodeURIComponent(data), { headers: { 'content-type': head.replace(/;base64$/, '') } })); }
  const stop = load(r.method, r.url, [...r.headers], body, r.credentials, (a) => a
    ? resolve(Object.assign(new Response(a.data, { status: a.status, headers: a.type ? { 'content-type': a.type } : {} }), { url: a.url, redirected: a.url !== r.url }))
    : reject(new TypeError('Failed to fetch')));
  r.signal.addEventListener('abort', () => { stop(); reject(r.signal.reason); });
});
class AbortSignal extends EventTarget {
  aborted = false; reason = undefined; onabort = null;
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(reason) { const c = new AbortController(); c.abort(reason); return c.signal; }
  static timeout(ms) { const c = new AbortController(); setTimeout(() => c.abort(problem('TimeoutError', 'It took too long')), ms); return c.signal; }
  static any(all) { const c = new AbortController(); for (const s of all) if (s.aborted) c.abort(s.reason); else s.addEventListener('abort', () => c.abort(s.reason)); return c.signal; }
}
class AbortController {
  signal = new AbortSignal();
  abort(reason) { const s = this.signal; if (s.aborted) return; s.aborted = true; s.reason = reason ?? problem('AbortError', 'The operation was aborted'); fire(s, new Event('abort')); }
}
class XMLHttpRequest extends EventTarget {
  readyState = 0; status = 0; statusText = ''; responseType = ''; responseURL = ''; timeout = 0; withCredentials = false; upload = new EventTarget();
  open(method, url, wait = true) { hide(this, { _$m: String(method).toUpperCase(), _$u: absolute(url), _$h: new Headers(), _$wait: wait, _$data: '', _$text: null, _$buffer: null, _$xml: null }); this._$state(1); }
  setRequestHeader(k, v) { this._$h.append(k, v); }
  overrideMimeType(type) { this._$type = String(type); }
  getResponseHeader(k) { return this._$r?.get(k) ?? null; }
  getAllResponseHeaders() { return [...(this._$r ?? [])].map(([k, v]) => `${k}: ${v}\r\n`).join(''); }
  get responseText() { return this._$text ??= asText(this._$data ?? ''); }
  get response() {
    if (this.readyState !== 4 && !/^(|text)$/.test(this.responseType)) return null;
    switch (this.responseType) {
      case 'json': try { return JSON.parse(this.responseText); } catch { return null; }
      case 'document': return this.responseXML ?? parsed(this.responseText);
      case 'arraybuffer': return this._$buffer ??= asBytes(this._$data ?? '').slice().buffer;
      case 'blob': return new Blob([this._$data ?? ''], { type: this.getResponseHeader('content-type') ?? '' });
      default: return this.responseText;
    }
  }
  get responseXML() { return this.readyState === 4 && isXml(this._$type ?? this.getResponseHeader('content-type') ?? '') ? this._$xml ??= parsedXml(asText(this._$data ?? '')) : null; }
  _$state(n) { this.readyState = n; this._$say('readystatechange'); }
  _$say(type) { const e = new ProgressEvent(type, { loaded: this._$data?.length ?? 0 }); fire(this, e); }
  send(body) {
    const [text, type] = bodyOf(body);
    if (type && !this._$h.has('content-type')) this._$h.set('content-type', type);
    if (!this._$wait) log('a request that holds up the page is not supported:', this._$u);
    this._$say('loadstart');
    hide(this, { _$stop: load(this._$m, this._$u, [...this._$h], text, this.withCredentials ? 'include' : 'same-origin', (a) => {
      if (a) { this.status = a.status; this.responseURL = a.url; hide(this, { _$data: a.data, _$r: new Headers(a.type ? { 'content-type': a.type } : {}) }); this._$state(2); this._$state(3); }
      this._$state(4); this._$say(a ? 'load' : 'error'); this._$say('loadend');
    }) });
  }
  abort() { this._$stop?.(); this._$say('abort'); }
}
for (const [i, k] of ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].entries()) XMLHttpRequest[k] = XMLHttpRequest.prototype[k] = i;

// Films in pieces, which scripts hand over: they decide what is loaded, and when.

/** It plays something else now. */
const letGo = (m) => {
  const s = m.source;
  m.source = null; m.ready = 0; m.goal = -1; m.waits = false; m.shown = false;
  if (!s) return;
  s._$n = null;
  for (const b of s._$b) { b._$gone = true; b._$r = []; b.updating = false; }
  s._$b.length = s._$active.length = 0;
  s._$go('closed');
};
const buffersClass = class SourceBufferList extends EventTarget { constructor(all) { super(); hide(this, { _$b: all }); } get length() { return this._$b.length; } item(i) { return this._$b[i] ?? null; } [Symbol.iterator]() { return this._$b[Symbol.iterator](); } };
/** So that they can be asked for by number. */
const bufferList = (all) => new Proxy(new buffersClass(all), { get(o, k) { if (typeof k === 'string' && /^\d+$/.test(k)) return all[k]; const v = o[k]; return typeof v === 'function' && k !== 'constructor' ? v.bind(o) : v; }, has(o, k) { return typeof k === 'string' && /^\d+$/.test(k) ? +k < all.length : k in o; } });
const isWebm = (type) => /^\s*(audio|video)\/webm/i.test(type);
const micro = (t) => Math.round(Math.min(Math.max(t, -1e10), 1e10) * 1e6);
/** Parts of what both have. */
const common = (a, b) => a.flatMap(([f, t]) => b.map(([g, u]) => [Math.max(f, g), Math.min(t, u)]).filter(([x, y]) => x < y));
class MediaSource extends EventTarget {
  constructor() { super(); hide(this, { _$n: null, _$b: [], _$active: [], _$length: NaN, _$live: null, _$next: 1, _$i: 0 }); hide(this, { _$lists: [bufferList(this._$b), bufferList(this._$active)] }); this.readyState = 'closed'; this.onsourceopen = this.onsourceended = this.onsourceclose = null; }
  get sourceBuffers() { return this._$lists[0]; }
  get activeSourceBuffers() { return this._$lists[1]; }
  _$go(state) { if (this.readyState === state) return; this.readyState = state; setTimeout(() => fire(this, new Event({ open: 'sourceopen', ended: 'sourceended', closed: 'sourceclose' }[state])), 0); }
  _$ask(...what) { if (this._$n) ask(ASK.MEDIA, join(this._$n._$k, 'feed', ...what)); }
  _$open() { if (this.readyState !== 'open') throw problem('InvalidStateError', 'It is not open'); if (this._$b.some((b) => b.updating)) throw problem('InvalidStateError', 'Something is still being added'); }
  /** What all of them have. */
  _$all() {
    if (!this._$b.length) return [];
    const all = this._$b.map((b) => b._$r), end = Math.max(...all.map((r) => r.at(-1)?.[1] ?? 0));
    // At the end, one can be shorter.
    return all.map((r) => this.readyState === 'ended' && r.length ? [...r.slice(0, -1), [r.at(-1)[0], end]] : r).reduce(common);
  }
  _$seekable() {
    if (this._$length !== Infinity) return upTo(this._$length);
    const all = this._$all(), end = all.at(-1)?.[1];
    if (this._$live) return new TimeRanges([[Math.min(this._$live[0], all[0]?.[0] ?? Infinity), Math.max(this._$live[1], end ?? 0)]]);
    return upTo(end ?? 0);
  }
  get duration() { return this.readyState === 'closed' ? NaN : this._$length; }
  set duration(v) {
    if (Number.isNaN(v = +v) || v < 0) throw new TypeError('This is no length');
    this._$open();
    this._$set(v);
  }
  _$set(v) {
    if (v === this._$length) return;
    this._$length = v;
    this._$ask('length', 0, 0, v === Infinity ? '' : Math.round(v * 1000));
    const n = this._$n, m = n && mediaOf(n);
    if (m?.ready) { m.length = v; send(n, 'durationchange'); }
  }
  addSourceBuffer(type) {
    if (!String(type)) throw new TypeError('It must have a kind');
    if (!MediaSource.isTypeSupported(type)) throw problem('NotSupportedError', `${type} cannot be played`);
    if (this.readyState !== 'open') throw problem('InvalidStateError', 'It is not open');
    if (this._$b.length > 7 || this._$n && mediaOf(this._$n).ready) throw problem('QuotaExceededError', 'There can be no more');
    const b = new SourceBuffer(inside, this, this._$next++, String(type));
    this._$b.push(b); this._$active.push(b);
    this._$ask('add', b._$id, 0, isWebm(type) ? 1 : 0);
    for (const l of this._$lists) setTimeout(() => fire(l, new Event('addsourcebuffer')), 0);
    return b;
  }
  removeSourceBuffer(b) {
    const i = this._$b.indexOf(b);
    if (i < 0) throw problem('NotFoundError', 'It is not one of these');
    if (b.updating) b._$stop();
    b._$gone = true;
    this._$b.splice(i, 1); this._$active.splice(this._$active.indexOf(b), 1);
    this._$ask('drop', b._$id, 0);
    for (const l of this._$lists) setTimeout(() => fire(l, new Event('removesourcebuffer')), 0);
  }
  endOfStream(why) {
    this._$open();
    if (why !== undefined) { this._$fail(why); return; }
    const end = Math.max(0, ...this._$b.map((b) => b._$r.at(-1)?.[1] ?? 0));
    this._$ask('end', 0, 0, 1);
    this._$go('ended');
    if (end) this._$set(end);
  }
  _$fail(why) {
    const n = this._$n;
    this._$go('ended');
    if (n) setTimeout(() => { if (this._$n === n) { ask(ASK.MEDIA, join(n._$k, 'pause')); tell.MEDIA(n._$k, 'failed', String(why)); } }, 0);
  }
  setLiveSeekableRange(a, b) { this._$open(); if (!(a >= 0 && a <= b)) throw new TypeError('This is no range'); this._$live = [+a, +b]; }
  clearLiveSeekableRange() { this._$open(); this._$live = null; }
  _$told(id, order, room, ranges, wrong) {
    const b = this._$b.find((b) => b._$id === +id);
    if (!b) return;
    b._$room = +room;
    b._$r = ranges ? ranges.split(',').map((r) => r.split('-').map((t) => t / 1e6)) : [];
    if (b.updating && +order === b._$order) b._$done(wrong);
  }
  static isTypeSupported(type) {
    type = String(type).toLowerCase();
    if (!/^\s*(audio|video)\/(webm|mp4)\s*(;|$)/.test(type)) return false;
    const codecs = /codecs\s*=\s*("[^"]*"|'[^']*'|[^;\s]*)/.exec(type)?.[1].replace(/["']/g, '');
    if (codecs === undefined) return isWebm(type);
    // Pictures with 8 bits for each color.
    return codecs.split(',').map((c) => c.trim()).every((c) => !isWebm(type) && /^(avc[13]\.(42|4d|64)|h(vc|ev)1\.1\.)/.test(c) && patented(c) || (isWebm(type) ? /^(vp8|vp9|vp09\.00(\.\d\d(\.08.*)?)?|av01(\.0\.\d\d[mh]\.08.*)?|opus|vorbis)$/ : /^(mp4a\.40\.(2|5|29)|mp4a\.67|opus|vp09\.00(\.\d\d(\.08.*)?)?|av01\.0\.\d\d[mh]\.08.*)$/).test(c));
  }
  static get canConstructInDedicatedWorker() { return false; }
}
/** Only this file makes some objects. */
const inside = {};
class SourceBuffer extends EventTarget {
  constructor(by, source, id, type) {
    if (by !== inside) throw new TypeError('Illegal constructor');
    super();
    hide(this, { _$s: source, _$id: id, _$t: type, _$r: [], _$room: Infinity, _$order: 0, _$gone: false, _$from: 0, _$to: Infinity, _$offset: 0, _$mode: 'segments' });
    this.updating = false;
    this.onupdatestart = this.onupdate = this.onupdateend = this.onerror = this.onabort = null;
  }
  _$free() { if (this._$gone) throw problem('InvalidStateError', 'It was removed'); if (this.updating) throw problem('InvalidStateError', 'Something is still being added'); }
  _$reopen() { const s = this._$s; if (s.readyState === 'ended') { s._$ask('end', 0, 0, 0); s._$go('open'); } }
  get buffered() { if (this._$gone) throw problem('InvalidStateError', 'It was removed'); return new TimeRanges(this._$r); }
  get mode() { return this._$mode; }
  set mode(v) { this._$free(); if (v === 'segments' || v === 'sequence') { this._$reopen(); this._$mode = v; } }
  get timestampOffset() { return this._$offset; }
  set timestampOffset(v) { if (!Number.isFinite(v = +v)) throw new TypeError('This is no time'); this._$free(); this._$reopen(); this._$offset = v; }
  get appendWindowStart() { return this._$from; }
  set appendWindowStart(v) { this._$free(); if (!((v = +v) >= 0 && v < this._$to)) throw new TypeError('This is no time'); this._$from = v; }
  get appendWindowEnd() { return this._$to; }
  set appendWindowEnd(v) { this._$free(); if (!((v = +v) > this._$from)) throw new TypeError('This is no time'); this._$to = v; }
  get audioTracks() { return []; } get videoTracks() { return []; } get textTracks() { return []; }
  _$begin() { this.updating = true; this._$order++; const order = this._$order; setTimeout(() => { if (this.updating && this._$order === order) fire(this, new Event('updatestart')); }, 0); }
  _$done(wrong) {
    this.updating = false;
    if (wrong) { log('a piece of a film cannot be played:', wrong); fire(this, new Event('error')); fire(this, new Event('updateend')); this._$s._$fail(wrong); return; }
    fire(this, new Event('update')); fire(this, new Event('updateend'));
  }
  _$stop() { this.updating = false; this._$order++; setTimeout(() => { fire(this, new Event('abort')); fire(this, new Event('updateend')); }, 0); }
  appendBuffer(data) {
    if (!isBinary(data)) throw new TypeError('These are no bytes');
    this._$free();
    const s = this._$s;
    if (s._$n && mediaOf(s._$n).error) throw problem('InvalidStateError', 'It has failed');
    this._$reopen();
    const all = viewOf(data);
    if (all.length > this._$room) throw problem('QuotaExceededError', 'There is no more room');
    this._$begin();
    const part = 1 << 20, end = this._$to === Infinity ? '' : micro(this._$to);
    for (let at = 0; at === 0 || at < all.length; at += part) {
      const n = s._$n;
      if (n) ask(ASK.MEDIA, join(n._$k, 'feed', 'append', this._$id, this._$order, micro(this._$offset), micro(this._$from), end, this._$mode === 'sequence' ? 1 : 0) + '\0' + (at + part >= all.length ? '1' : '0') + bytes(1, all.slice(at, at + part)));
    }
  }
  appendBufferAsync(data) { return new Promise((yes, no) => { this.appendBuffer(data); this.addEventListener('updateend', () => yes(), { once: true }); this.addEventListener('error', () => no(problem('AbortError', 'It cannot be played')), { once: true }); }); }
  remove(from, to) {
    this._$free();
    if (!(from >= 0) || from === Infinity || !(to > from)) throw new TypeError('This is no range');
    this._$reopen();
    this._$begin();
    this._$s._$ask('remove', this._$id, this._$order, micro(+from), to === Infinity ? '' : micro(+to));
  }
  abort() {
    if (this._$gone || this._$s.readyState !== 'open') throw problem('InvalidStateError', 'It is not open');
    if (this.updating) this._$stop();
    this._$s._$ask('abort', this._$id, 0);
    this._$from = 0; this._$to = Infinity;
  }
  changeType(type) {
    if (!MediaSource.isTypeSupported(type)) throw problem('NotSupportedError', `${type} cannot be played`);
    this._$free(); this._$reopen();
    this._$t = String(type);
    this._$s._$ask('change', this._$id, 0, isWebm(type) ? 1 : 0);
  }
}
for (const [C, names] of [[MediaSource, 'readyState'], [SourceBuffer, 'updating']]) for (const k of names.split(' ')) if (!(k in C.prototype)) C.prototype[k] = undefined;

// Other things of the window.

class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(t = '') { return asBytes(String(t)); }
  encodeInto(t, to) { const b = this.encode(t).subarray(0, to.length); to.set(b); return { read: t.length, written: b.length }; }
}
class TextDecoder {
  constructor(name = 'utf-8', o = {}) { this.encoding = String(name).toLowerCase(); this.fatal = !!o.fatal; this.ignoreBOM = !!o.ignoreBOM; hide(this, { _$rest: null }); }
  decode(b, o = {}) {
    if (!b && !this._$rest) return '';
    let a = b ? viewOf(b) : new Uint8Array();
    if (/^(iso-8859|windows-125|latin|ascii)/.test(this.encoding)) return bytes(1, a);
    if (this._$rest) a = asBytes(gather([this._$rest, a]));
    hide(this, { _$rest: null });
    // A character may be spread over two parts.
    if (o.stream) for (let i = 1; i < 4 && i <= a.length; i++) if (a[a.length - i] >= 0xC0) { if (i < (a[a.length - i] >= 0xF0 ? 4 : a[a.length - i] >= 0xE0 ? 3 : 2)) { hide(this, { _$rest: a.slice(-i) }); a = a.subarray(0, -i); } break; }
    const text = bytes(3, a);
    if (this.fatal && text.includes('\uFFFD')) throw new TypeError('This is not valid text');
    return this.ignoreBOM ? text : text.replace(/^\uFEFF/, '');
  }
}
const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const btoa = (t) => {
  t = String(t);
  let out = '';
  for (let i = 0; i < t.length; i += 3) {
    const [a, b, c] = [t.charCodeAt(i), t.charCodeAt(i + 1), t.charCodeAt(i + 2)];
    if (a > 255 || b > 255 || c > 255) throw problem('InvalidCharacterError', 'Only characters up to 255 can be encoded');
    const n = a << 16 | (b || 0) << 8 | (c || 0);
    out += letters[n >> 18] + letters[n >> 12 & 63] + (i + 1 < t.length ? letters[n >> 6 & 63] : '=') + (i + 2 < t.length ? letters[n & 63] : '=');
  }
  return out;
};
const atob = (t) => {
  t = String(t).replace(/\s/g, '').replace(/={1,2}$/, '');
  if (t.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(t)) throw problem('InvalidCharacterError', 'This is not valid base64');
  let out = '', n = 0, bits = 0;
  for (const c of t) { n = n << 6 | letters.indexOf(c); bits += 6; if (bits >= 8) { bits -= 8; out += String.fromCharCode(n >> bits & 255); n &= (1 << bits) - 1; } }
  return out;
};
/** `kept`: whether it is still there when the site is opened again. */
const storage = (kept) => {
  const all = new Map();
  const save = () => { if (kept) ask(ASK.STORE, [...all].flat().map(cut).join('\0')); };
  const methods = {
    getItem: (k) => all.get(String(k)) ?? null,
    setItem: (k, v) => { k = String(k); v = String(v); let size = k.length + v.length; for (const [a, b] of all) if (a !== k) size += a.length + b.length; if (size > 1e6) throw problem('QuotaExceededError', 'There is no more space'); all.set(k, v); save(); },
    removeItem: (k) => { if (all.delete(String(k))) save(); }, clear: () => { all.clear(); save(); }, key: (i) => [...all.keys()][i] ?? null,
  };
  return new Proxy(methods, {
    get: (t, k) => k === 'length' ? all.size : k === '_$all' ? all : Object.hasOwn(t, k) ? t[k] : typeof k === 'string' ? all.get(k) : undefined,
    set: (_, k, v) => { methods.setItem(k, v); return true; }, has: (t, k) => k in t || all.has(k), deleteProperty: (_, k) => { methods.removeItem(k); return true; },
    ownKeys: () => [...all.keys()], getOwnPropertyDescriptor: (_, k) => all.has(k) ? { value: all.get(k), enumerable: true, configurable: true, writable: true } : undefined,
  });
};
const localStorage = storage(true), sessionStorage = storage(false);
/** Those that watch where elements are. They look again whenever the page was arranged or moved. */
const lookers = new Set();
let arranging = false;
const lookAgain = () => { for (const o of [...lookers]) o._$look(); };
class Looker {
  constructor(f) { hide(this, { _$f: f, _$n: new Map(), _$soon: false }); }
  observe(n) {
    if (this._$n.has(n)) return;
    this._$n.set(n, undefined); lookers.add(this);
    if (this._$soon) return;
    this._$soon = true;
    // What is new has no place before the page is arranged again; then all look anyway.
    setTimeout(() => { this._$soon = false; if (!dirty && !arranging && boxes.size) this._$look(); }, 0);
  }
  unobserve(n) { this._$n.delete(n); if (!this._$n.size) lookers.delete(this); }
  disconnect() { this._$n.clear(); lookers.delete(this); }
  takeRecords() { return []; }
  _$look() {
    const news = [];
    for (const [n, old] of this._$n) {
      const [now, entry] = this._$state(n, old);
      if (now !== old) { this._$n.set(n, now); if (entry) news.push(entry()); }
    }
    if (news.length) attempt(() => this._$f.call(this, news, this));
  }
}
class IntersectionObserver extends Looker {
  constructor(f, options = {}) {
    super(f);
    const { root = null, rootMargin, threshold = 0 } = options ?? {}, limits = [threshold].flat().map(Number).sort((a, b) => a - b);
    if (limits.some((t) => !(t >= 0 && t <= 1))) throw new RangeError('A threshold is a number from 0 to 1');
    const m = String(rootMargin || '0px').trim().split(/\s+/).map((t) => /^(-?[\d.]+)(px|%)$/.exec(t) ?? (t === '0' ? [0, 0, 'px'] : null));
    if (m.length > 4 || m.includes(null)) throw problem('SyntaxError', `'${rootMargin}' is not a margin`);
    const [top, right = top, bottom = top, left = right] = m;
    this.root = root; this.rootMargin = [top, right, bottom, left].map((s) => s[1] + s[2]).join(' '); this.thresholds = limits.length ? limits : [0];
    hide(this, { _$m: [top, right, bottom, left] });
  }
  _$state(target, old) {
    const at = this.root && this.root !== document ? this.root._$box ?? [0, 0, 0, 0] : [scroll.x, scroll.y, scroll.w, scroll.h], b = target._$box;
    const by = (i) => { const [, n, unit] = this._$m[i]; return unit === '%' ? n * at[i % 2 ? 2 : 3] / 100 : +n; };
    const [x0, y0, x1, y1] = [at[0] - by(3), at[1] - by(0), at[0] + at[2] + by(1), at[1] + at[3] + by(2)];
    let part = [0, 0, 0, 0], ratio = 0, count = 0;
    if (b && target.isConnected) {
      const [l, t, r, d] = [Math.max(b[0], x0), Math.max(b[1], y0), Math.min(b[0] + b[2], x1), Math.min(b[1] + b[3], y1)];
      // Something without a size is seen, too, if its place is.
      if (l <= r && t <= d) {
        part = [l, t, r - l, d - t];
        ratio = b[2] * b[3] ? part[2] * part[3] / (b[2] * b[3]) : 1;
        count = this.thresholds.filter((t) => t <= ratio).length;
      }
    }
    if (count === old) return [old];
    const rect = (r) => new DOMRect(r[0] - scroll.x, r[1] - scroll.y, r[2], r[3]);
    return [count, () => Object.assign(new IntersectionObserverEntry(), {
      target, isIntersecting: count > 0, intersectionRatio: ratio, boundingClientRect: target.getBoundingClientRect(), intersectionRect: count ? rect(part) : new DOMRect(), rootBounds: rect([x0, y0, x1 - x0, y1 - y0]), time: now(),
    })];
  }
}
class ResizeObserver extends Looker {
  _$state(target, old = '0 0') {
    const r = target.getBoundingClientRect(), size = [{ inlineSize: r.width, blockSize: r.height }], now = `${r.width} ${r.height}`;
    if (now === old) return [old];
    return [now, () => ({ target, contentRect: new DOMRect(0, 0, r.width, r.height), borderBoxSize: size, contentBoxSize: size, devicePixelContentBoxSize: size })];
  }
}
class MessagePort extends EventTarget {
  onmessage = null;
  postMessage(data) { const to = this._$other; setTimeout(() => { const e = new MessageEvent('message', { data }); fire(to, e); }, 0); }
  start() { } close() { }
}
class MessageChannel { constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); hide(this.port1, { _$other: this.port2 }); hide(this.port2, { _$other: this.port1 }); } }
class BroadcastChannel extends EventTarget { constructor(name) { super(); this.name = name; } postMessage() { } close() { } }
const copy = (v, seen = new Map()) => {
  if (typeof v === 'function' || typeof v === 'symbol' || v instanceof Node) throw problem('DataCloneError', 'This cannot be copied');
  if (v === null || typeof v !== 'object') return v;
  if (seen.has(v)) return seen.get(v);
  const keep = (n) => { seen.set(v, n); return n; };
  if (v instanceof Date) return keep(new Date(+v));
  if (v instanceof RegExp) return keep(new RegExp(v));
  if (v instanceof ArrayBuffer) return keep(v.slice(0));
  if (ArrayBuffer.isView(v)) return keep(v.slice ? v.slice() : v);
  if (v instanceof Map) { const n = keep(new Map()); for (const [a, b] of v) n.set(copy(a, seen), copy(b, seen)); return n; }
  if (v instanceof Set) { const n = keep(new Set()); for (const a of v) n.add(copy(a, seen)); return n; }
  if (v instanceof Error) return keep(Object.assign(new v.constructor(v.message)));
  const n = keep(Array.isArray(v) ? [] : {});
  for (const k of Object.keys(v)) n[k] = copy(v[k], seen);
  return n;
};
const media = (q) => String(q).toLowerCase().split(',').some((part) => part.split(/\band\b/).every((p) => {
  p = p.trim();
  const m = /\(\s*(min|max)-(width|height)\s*:\s*([\d.]+)(px|em|rem)?\s*\)/.exec(p);
  if (m) { const size = (m[2] === 'width' ? scroll.w : scroll.h), limit = m[3] * (m[4] && m[4] !== 'px' ? 16 : 1); return m[1] === 'min' ? size >= limit : size <= limit; }
  return /^(only )?(screen|all)$/.test(p) || /prefers-color-scheme:\s*light|prefers-reduced-motion:\s*reduce|hover:\s*hover|pointer:\s*fine/.test(p) || /orientation:\s*landscape/.test(p) && scroll.w >= scroll.h || /orientation:\s*portrait/.test(p) && scroll.w < scroll.h;
}));
class MediaQueryList extends EventTarget { }
const matchMedia = (q) => { const l = new MediaQueryList(); return Object.assign(l, { matches: media(q), media: String(q), onchange: null, addListener() { }, removeListener() { } }); };
const inlineTags = new Set('a span b i em strong small label code img input button select textarea sub sup u s abbr cite q time mark'.split(' '));
const getComputedStyle = (n) => {
  const own = n._$style ?? (n._$a?.has('style') ? styleOf(n) : null), all = new Map(own ? own._$all : []);
  const set = (k, v) => { if (!all.has(k)) all.set(k, v); };
  const box = n._$box;
  if (boxes.size && !box && n.isConnected && n._$k < boxedKey) all.set('display', 'none');
  set('display', /^(script|style|head|title|meta|link|template)$/.test(n._$tag) || n._$a?.has('hidden') ? 'none' : inlineTags.has(n._$tag) ? 'inline' : 'block');
  set('visibility', 'visible'); set('position', 'static'); set('opacity', '1'); set('overflow', 'visible'); set('overflow-y', 'visible'); set('overflow-x', 'visible'); set('float', 'none'); set('font-size', '16px'); set('line-height', '19px');
  set('color', 'rgb(0, 0, 0)'); set('background-color', 'rgba(0, 0, 0, 0)'); set('direction', 'ltr'); set('transform', 'none'); set('z-index', 'auto'); set('transition-duration', '0s'); set('animation-name', 'none'); set('animation-duration', '0s');
  for (const s of ['margin', 'padding']) for (const d of ['top', 'right', 'bottom', 'left']) set(`${s}-${d}`, '0px');
  if (box) { set('width', box[2] + 'px'); set('height', box[3] + 'px'); } else { set('width', 'auto'); set('height', 'auto'); }
  return styleOf(null, all);
};
const selection = { rangeCount: 0, isCollapsed: true, type: 'None', anchorNode: null, focusNode: null, toString: () => '', removeAllRanges() { }, addRange() { }, getRangeAt: () => new Range(), collapse() { }, selectAllChildren() { }, empty() { } };
const say = (t) => { ask(ASK.SAY, cut(t).slice(0, 500)); };
const navigator = {
  mediaCapabilities: {
    /** Films are decoded without help of the hardware. */
    async decodingInfo(c) { const v = c?.video, supported = [v, c?.audio].every((p) => !p || !!playable(p.contentType)) && !c?.keySystemConfiguration; return { supported, smooth: supported && !(v?.width * v?.height * (v?.framerate || 30) > 1920 * 1080 * 30), powerEfficient: false, configuration: c }; },
  },
  userAgent: 'Mozilla/5.0 (VayraOS; aarch64) VayraBrowser/1.0', appName: 'Netscape', appVersion: '5.0', appCodeName: 'Mozilla', product: 'Gecko', platform: 'VayraOS', vendor: '',
  language: 'en-US', languages: ['en-US', 'en'], onLine: true, cookieEnabled: true, hardwareConcurrency: 1, maxTouchPoints: 0, webdriver: false, doNotTrack: '1', plugins: [], mimeTypes: [],
  javaEnabled: () => false, sendBeacon: () => true, vibrate: () => false,
  clipboard: { writeText: () => Promise.reject(problem('NotAllowedError', 'not allowed')), readText: () => Promise.reject(problem('NotAllowedError', 'not allowed')) },
  permissions: { query: () => Promise.resolve({ state: 'denied', addEventListener() { } }) },
};
const random = (n) => { const hex = ask(ASK.RANDOM, String(n)) ?? ''; return Array.from({ length: n }, (_, i) => parseInt(hex.substr(i * 2, 2), 16) || 0); };
const crypto = {
  getRandomValues(a) { const b = new Uint8Array(a.buffer, a.byteOffset, a.byteLength); if (b.length > 65536) throw problem('QuotaExceededError', 'Too many'); for (let i = 0; i < b.length; i += 1024) b.set(random(Math.min(1024, b.length - i)), i); return a; },
  randomUUID() { const b = random(16); b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128; return b.map((x, i) => (/^(4|6|8|10)$/.test(i) ? '-' : '') + x.toString(16).padStart(2, '0')).join(''); },
};
const console = {};
for (const k of ['log', 'info', 'warn', 'error', 'debug', 'trace', 'dir', 'table', 'group', 'groupCollapsed']) console[k] = log;
for (const k of ['groupEnd', 'time', 'timeEnd', 'timeLog', 'count', 'clear', 'countReset']) console[k] = () => { };
console.assert = (ok, ...a) => { if (!ok) log('assertion failed:', ...a); };

// Numbers, dates and words, as people in English-speaking countries write them. There are
// no other languages yet.

const LANGUAGES = {
  locale: (l) => [l ?? []].flat().map(String),
  first: (l) => LANGUAGES.locale(l).find((x) => /^en\b/i.test(x)) ?? 'en-US',
};
const called = (o, value) => Object.defineProperty(o, Symbol.toStringTag, { value, configurable: true });
const speaks = (C) => { hide(C, { supportedLocalesOf: (l) => LANGUAGES.locale(l).filter((x) => /^en\b/i.test(x)) }); called(C.prototype, `Intl.${C.name}`); return C; };
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const SIGNS = { USD: '$', EUR: '€', GBP: '£', INR: '₹', JPY: '¥', CNY: 'CN¥', KRW: '₩', AUD: 'A$', CAD: 'CA$', BRL: 'R$', NZD: 'NZ$', HKD: 'HK$' };
const joined = (parts) => parts.map((p) => p.value).join('');
class NumberFormat {
  constructor(l, o = {}) {
    const whole = o.style === 'currency' && /^(JPY|KRW)$/i.test(o.currency ?? ''), money = o.style === 'currency' && !whole;
    if (o.style === 'currency' && !o.currency) throw new TypeError('A currency is needed');
    const least = o.minimumFractionDigits ?? (money && o.maximumFractionDigits === undefined ? 2 : 0);
    const usual = money ? 2 : whole || o.style === 'percent' || o.notation === 'compact' ? 0 : 3;
    const most = Math.max(least, o.maximumFractionDigits ?? usual);
    if (!(least >= 0 && most <= 100)) throw new RangeError('That many digits are not possible');
    hide(this, { _$l: LANGUAGES.first(l), _$o: { style: 'decimal', notation: 'standard', signDisplay: 'auto', minimumIntegerDigits: 1, ...o, minimumFractionDigits: least, maximumFractionDigits: most } });
    hide(this, { format: (n) => joined(this.formatToParts(n)) });
  }
  formatToParts(n) {
    const o = this._$o, out = [], put = (type, value) => { if (value !== '') out.push({ type, value }); };
    if (typeof n !== 'bigint') n = Number(n);
    const big = typeof n === 'bigint', minus = n < 0 || Object.is(n, -0);
    let size = n < 0 ? -n : n, unit = '';
    if (o.style === 'percent') size = big ? size * 100n : size * 100;
    let most = o.maximumFractionDigits;
    if (o.notation === 'compact' && !big && isFinite(size)) {
      let i = 0;
      while (i < 4 && size >= 999.5) { size /= 1000; i++; }
      unit = o.compactDisplay === 'long' ? ['', ' thousand', ' million', ' billion', ' trillion'][i] : ['', 'K', 'M', 'B', 'T'][i];
      if (o.maximumSignificantDigits === undefined && size < 100) most = Math.max(most, size < 10 ? 1 : 0);
    }
    let text = big ? String(size) : !isFinite(size) ? '' : size >= 1e21 ? BigInt(size).toString() : o.maximumSignificantDigits || o.minimumSignificantDigits
      ? (() => { const t = Number(size.toPrecision(o.maximumSignificantDigits ?? 21)); const e = size ? Math.floor(Math.log10(size)) : 0; return t.toFixed(Math.min(100, Math.max(0, (o.maximumSignificantDigits ?? 21) - 1 - e))).replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, ''); })()
      : size.toFixed(most);
    let [head, tail = ''] = text.split('.');
    if (!o.maximumSignificantDigits) while (tail.length > o.minimumFractionDigits && tail.endsWith('0')) tail = tail.slice(0, -1);
    head = head.padStart(text ? o.minimumIntegerDigits : 0, '0');
    const zero = /^0*$/.test(head + tail) && text !== '';
    const sign = minus && !(zero && o.signDisplay !== 'negative' && o.signDisplay !== 'auto') ? '-' : '';
    if (o.signDisplay !== 'never') { if (sign && !(zero && o.signDisplay === 'negative')) put('minusSign', '-'); else if (!minus && (o.signDisplay === 'always' || o.signDisplay === 'exceptZero' && !zero)) put('plusSign', '+'); }
    const code = String(o.currency ?? '').toUpperCase();
    if (o.style === 'currency' && o.currencyDisplay !== 'name') { const s = o.currencyDisplay === 'code' ? code : SIGNS[code] ?? code; put('currency', s); if (/\w$/.test(s)) put('literal', '\u00A0'); }
    if (text === '') put(n !== n ? 'nan' : 'infinity', n !== n ? 'NaN' : '∞');
    else {
      const groups = o.useGrouping === false || o.useGrouping === 'false' || o.notation === 'compact' && head.length < 5 ? [head]
        : /^en-IN$/i.test(this._$l) ? head.replace(/(\d)(?=(\d\d)*\d{3}$)/g, '$1,').split(',') : head.replace(/\B(?=(\d{3})+$)/g, ',').split(',');
      groups.forEach((g, i) => { if (i) put('group', ','); put('integer', g); });
      if (tail) { put('decimal', '.'); put('fraction', tail); }
    }
    if (unit) put('compact', unit);
    if (o.style === 'percent') put('percentSign', '%');
    if (o.style === 'currency' && o.currencyDisplay === 'name') { put('literal', ' '); put('currency', code); }
    if (o.style === 'unit') { put('literal', ' '); put('unit', String(o.unit) + (o.unitDisplay === 'long' && text !== '1' ? 's' : '')); }
    return out;
  }
  resolvedOptions() { return { locale: this._$l, numberingSystem: 'latn', useGrouping: 'auto', ...this._$o }; }
}
class DateTimeFormat {
  constructor(l, o = {}) {
    o = { ...o };
    const parts = ['weekday', 'era', 'year', 'month', 'day', 'dayPeriod', 'hour', 'minute', 'second', 'fractionalSecondDigits'];
    if (o.dateStyle || o.timeStyle) {
      const d = o.dateStyle, t = o.timeStyle;
      if (d) Object.assign(o, d === 'short' ? { year: '2-digit', month: 'numeric', day: 'numeric' } : { year: 'numeric', month: d === 'medium' ? 'short' : 'long', day: 'numeric' }, d === 'full' ? { weekday: 'long' } : {});
      if (t) Object.assign(o, { hour: 'numeric', minute: '2-digit' }, t === 'short' ? {} : { second: '2-digit' }, t === 'long' || t === 'full' ? { timeZoneName: 'short' } : {});
    } else if (!parts.some((p) => o[p])) Object.assign(o, { year: 'numeric', month: 'numeric', day: 'numeric' });
    if (o.timeZone !== undefined && !/^([A-Za-z_]+(\/[\w+-]+)*|[+-]\d\d(:?\d\d)?)$/.test(o.timeZone)) throw new RangeError(`There is no time zone ${o.timeZone}`);
    hide(this, { _$l: LANGUAGES.first(l), _$o: o });
    hide(this, { format: (d) => joined(this.formatToParts(d)) });
  }
  formatToParts(when) {
    const o = { ...this._$o }, d = when === undefined ? new Date() : new Date(when), out = [];
    if (isNaN(d)) throw new RangeError('This is not a date');
    // Of other places only the one without a difference is known.
    const utc = /^(UTC|GMT|Etc\/(UTC|GMT)|[+-]00(:?00)?)$/i.test(o.timeZone ?? ''), get = (k) => d[`get${utc ? 'UTC' : ''}${k}`]();
    const put = (type, value) => out.push({ type, value: String(value) }), say = (value) => { if (out.length) put('literal', value); };
    const two = (n, how) => how === '2-digit' ? String(n).padStart(2, '0') : String(n), short = (list, i, how) => how === 'long' ? list[i] : how === 'narrow' ? list[i][0] : list[i].slice(0, 3);
    const british = /^en-(GB|IN|AU|NZ|IE|ZA)$/i.test(this._$l), words = /^(long|short|narrow)$/.test(o.month ?? '');
    if (british && !words && o.day && o.month) Object.assign(o, { day: '2-digit', month: '2-digit' });
    const year = () => put('year', o.year === '2-digit' ? String(get('FullYear') % 100).padStart(2, '0') : get('FullYear'));
    const month = () => put('month', words ? short(MONTHS, get('Month'), o.month) : two(get('Month') + 1, o.month)), day = () => put('day', two(get('Date'), o.day));
    if (o.weekday) put('weekday', short(DAYS, get('Day'), o.weekday));
    if (o.month || o.day || o.year) {
      say(british && words ? ' ' : ', ');
      const list = british ? [o.day && day, o.month && month, o.year && year] : [o.month && month, o.day && day, o.year && year];
      list.filter(Boolean).forEach((f, i) => { if (i) put('literal', !words ? '/' : f === year && o.day && !british ? ', ' : ' '); f(); });
    }
    if (o.hour || o.minute || o.second) {
      const half = o.hour && (o.hour12 ?? (o.hourCycle ? /^h1[12]$/.test(o.hourCycle) : !/^en-GB$/i.test(this._$l))), h = get('Hours');
      say(o.dateStyle === 'long' || o.dateStyle === 'full' ? ' at ' : ', ');
      let first = true;
      const next = (type, value) => { if (!first) put('literal', ':'); first = false; put(type, value); };
      if (o.hour) next('hour', two(half ? h % 12 || 12 : h, half ? o.hour : '2-digit'));
      if (o.minute) next('minute', two(get('Minutes'), o.hour || o.second ? '2-digit' : o.minute));
      if (o.second) next('second', two(get('Seconds'), o.minute ? '2-digit' : o.second));
      if (o.fractionalSecondDigits) { put('literal', '.'); put('fractionalSecond', String(get('Milliseconds')).padStart(3, '0').slice(0, o.fractionalSecondDigits)); }
      if (half) { put('literal', ' '); put('dayPeriod', h < 12 ? 'AM' : 'PM'); }
    }
    if (o.timeZoneName) { say(' '); put('timeZoneName', utc ? 'UTC' : 'GMT' + difference(d)); }
    return out;
  }
  formatRange(a, b) { const [x, y] = [this.format(a), this.format(b)]; return x === y ? x : `${x} – ${y}`; }
  resolvedOptions() { return { locale: this._$l, calendar: 'gregory', numberingSystem: 'latn', timeZone: this._$o.timeZone ?? (difference(new Date()) || 'UTC'), ...this._$o }; }
}
/** How far the clocks here are ahead of the common time, or nothing. */
const difference = (d) => { const m = -d.getTimezoneOffset(), a = Math.abs(m); return m ? `${m < 0 ? '-' : '+'}${String(Math.floor(a / 60)).padStart(2, '0')}:${String(a % 60).padStart(2, '0')}` : ''; };
class PluralRules {
  constructor(l, o = {}) { hide(this, { _$l: LANGUAGES.first(l), _$o: { type: 'cardinal', ...o } }); }
  select(n) {
    n = Number(n);
    if (this._$o.type !== 'ordinal') return n === 1 ? 'one' : 'other';
    return n % 100 > 10 && n % 100 < 14 ? 'other' : { 1: 'one', 2: 'two', 3: 'few' }[n % 10] ?? 'other';
  }
  resolvedOptions() { return { locale: this._$l, ...this._$o, pluralCategories: this._$o.type === 'ordinal' ? ['few', 'one', 'two', 'other'] : ['one', 'other'] }; }
}
class Collator {
  constructor(l, o = {}) {
    const plain = (t) => { t = String(t).normalize('NFKD'); return o.sensitivity === 'base' || o.sensitivity === 'case' ? t.replace(/\p{M}/gu, '') : t; };
    const parts = (t) => o.numeric ? t.split(/(\d+)/) : [t], order = (a, b) => a < b ? -1 : a > b ? 1 : 0;
    hide(this, { _$l: LANGUAGES.first(l), _$o: { usage: 'sort', sensitivity: 'variant', numeric: false, ...o } });
    hide(this, { compare: (a, b) => {
      const [x, y] = [plain(a), plain(b)], [p, q] = [parts(x.toLowerCase()), parts(y.toLowerCase())];
      for (let i = 0; i < Math.min(p.length, q.length); i++) { const c = i % 2 ? order(+p[i], +q[i]) : order(p[i], q[i]); if (c) return c; }
      return order(p.length, q.length) || (o.sensitivity === 'base' || o.sensitivity === 'accent' ? 0 : -order(x, y));
    } });
  }
  resolvedOptions() { return { locale: this._$l, ...this._$o }; }
}
class RelativeTimeFormat {
  constructor(l, o = {}) { hide(this, { _$l: LANGUAGES.first(l), _$o: { style: 'long', numeric: 'always', ...o } }); }
  format(n, unit) {
    n = Number(n); unit = String(unit).replace(/s$/, '');
    if (!/^(second|minute|hour|day|week|month|quarter|year)$/.test(unit)) throw new RangeError(`There is no unit ${unit}`);
    if (this._$o.numeric === 'auto') {
      const near = unit === 'day' ? ['yesterday', 'today', 'tomorrow'] : unit === 'second' ? [, 'now'] : /^(minute|hour)$/.test(unit) ? [, `this ${unit}`] : [`last ${unit}`, `this ${unit}`, `next ${unit}`];
      if (near[n + 1]) return near[n + 1];
    }
    const size = Math.abs(n), text = `${new NumberFormat().format(size)} ${unit}${size === 1 ? '' : 's'}`;
    return n < 0 || Object.is(n, -0) ? `${text} ago` : `in ${text}`;
  }
  formatToParts(n, unit) { return [{ type: 'literal', value: this.format(n, unit) }]; }
  resolvedOptions() { return { locale: this._$l, numberingSystem: 'latn', ...this._$o }; }
}
class ListFormat {
  constructor(l, o = {}) { hide(this, { _$l: LANGUAGES.first(l), _$o: { type: 'conjunction', style: 'long', ...o } }); }
  formatToParts(list) {
    list = [...list];
    const word = this._$o.type === 'unit' ? '' : this._$o.type === 'disjunction' ? 'or ' : 'and ';
    return list.flatMap((value, i) => [...(i ? [{ type: 'literal', value: i < list.length - 1 ? ', ' : (list.length > 2 || !word ? ', ' : ' ') + word }] : []), { type: 'element', value: String(value) }]);
  }
  format(list) { return joined(this.formatToParts(list)); }
  resolvedOptions() { return { locale: this._$l, ...this._$o }; }
}
class Segmenter {
  constructor(l, o = {}) { hide(this, { _$l: LANGUAGES.first(l), _$o: { granularity: 'grapheme', ...o } }); }
  segment(input) {
    input = String(input);
    const kind = this._$o.granularity, how = kind === 'word' ? /[\p{L}\p{N}_'’]+|\s+|[^]/gu : kind === 'sentence' ? /[^.!?]+[.!?]*\s*|[.!?]+\s*/gu : /\p{RI}{2}|\P{M}(?:[\p{M}\u200D\uFE0F\u{1F3FB}-\u{1F3FF}]|(?<=\u200D)\P{M})*|[^]/gu;
    const all = [...input.matchAll(how)].map((m) => ({ segment: m[0], index: m.index, input, ...(kind === 'word' ? { isWordLike: /[\p{L}\p{N}]/u.test(m[0]) } : {}) }));
    return { [Symbol.iterator]: () => all[Symbol.iterator](), containing: (i = 0) => all.find((s) => i >= s.index && i < s.index + s.segment.length) };
  }
  resolvedOptions() { return { locale: this._$l, ...this._$o }; }
}
class DisplayNames {
  constructor(l, o = {}) { hide(this, { _$l: LANGUAGES.first(l), _$o: { style: 'long', fallback: 'code', ...o } }); }
  of(code) { return this._$o.type === 'language' && /^en\b/i.test(code) ? 'English' : this._$o.fallback === 'none' ? undefined : String(code); }
  resolvedOptions() { return { locale: this._$l, ...this._$o }; }
}
class Locale {
  constructor(tag, o = {}) {
    const [language, ...rest] = String(tag).split('-');
    if (!/^[a-z]{2,8}$/i.test(language)) throw new RangeError(`There is no language ${tag}`);
    this.language = language.toLowerCase(); this.region = o.region ?? rest.find((p) => /^([a-z]{2}|\d{3})$/i.test(p))?.toUpperCase();
    this.script = o.script ?? rest.find((p) => /^[a-z]{4}$/i.test(p)); this.baseName = [this.language, this.script, this.region].filter(Boolean).join('-');
  }
  maximize() { return this; } minimize() { return this; } toString() { return this.baseName; }
}
called(Locale.prototype, 'Intl.Locale');
const callable = (C) => new Proxy(speaks(C), { apply: (_, __, a) => new C(...a) }); // Some write no `new`.
const Intl = {};
hide(Intl, { NumberFormat: callable(NumberFormat), DateTimeFormat: callable(DateTimeFormat), Collator: callable(Collator), ...Object.fromEntries([PluralRules, RelativeTimeFormat, ListFormat, Segmenter, DisplayNames].map((C) => [C.name, speaks(C)])), Locale,
  getCanonicalLocales: (l) => LANGUAGES.locale(l).map((x) => { if (!/^[a-z]{2,8}(-\w{1,8})*$/i.test(x)) throw new RangeError(`There is no language ${x}`); return x; }), supportedValuesOf: () => [] });
called(Intl, 'Intl');
const TIME = { hour: 'numeric', minute: '2-digit', second: '2-digit' }, DATE = { year: 'numeric', month: 'numeric', day: 'numeric' }, asksFor = (o, names) => names.some((n) => o?.[n]);
const ofDate = ['weekday', 'year', 'month', 'day', 'dateStyle'], ofTime = ['hour', 'minute', 'second', 'timeStyle', 'fractionalSecondDigits'];
const dated = (d, l, o) => isNaN(d) ? 'Invalid Date' : new DateTimeFormat(l, o).format(d);
hide(Number.prototype, { toLocaleString(l, o) { return new NumberFormat(l, o).format(this); } });
hide(BigInt.prototype, { toLocaleString(l, o) { return new NumberFormat(l, o).format(this.valueOf()); } });
hide(String.prototype, { localeCompare(t, l, o) { return new Collator(l, o).compare(this, t); } });
hide(Date.prototype, {
  toLocaleDateString(l, o) { return dated(this, l, asksFor(o, ofDate) ? o : { ...o, ...DATE }); },
  toLocaleTimeString(l, o) { return dated(this, l, asksFor(o, ofTime) ? o : { ...o, ...TIME }); },
  toLocaleString(l, o) { return dated(this, l, asksFor(o, [...ofDate, ...ofTime]) ? o : { ...o, ...DATE, ...TIME }); },
});

// What pages ask for, although it does little here.

const events = { ...Object.fromEntries(['Wheel', 'Drag'].map((k) => [`${k}Event`, eventClass(`${k}Event`, MouseEvent, { deltaX: 0, deltaY: 0, deltaMode: 0, dataTransfer: null })])),
  ...Object.fromEntries(Object.entries({ Clipboard: { clipboardData: null }, Close: { code: 0, reason: '', wasClean: false }, Toggle: { oldState: '', newState: '' }, PageTransition: { persisted: false }, BeforeUnload: {}, PromiseRejection: { promise: null, reason: undefined }, MediaQueryList: { matches: false, media: '' } }).map(([k, all]) => [`${k}Event`, eventClass(`${k}Event`, Event, all)])),
  CompositionEvent: eventClass('CompositionEvent', UIEvent, { data: '' }) };
class PerformanceObserver { observe() { } disconnect() { } takeRecords() { return []; } static supportedEntryTypes = []; }
class IntersectionObserverEntry { isIntersecting = false; intersectionRatio = 0; }
/** A connection that stays open, in both directions. */
const sockets = new Map();
class WebSocket extends EventTarget {
  constructor(url, protocols = []) {
    super();
    let to;
    try { to = new URL(url, baseUrl()).href.replace(/^http/, 'ws'); } catch { to = ''; }
    protocols = (Array.isArray(protocols) ? protocols : [protocols]).map(String);
    if (!/^wss?:[^#]*$/.test(to) || new Set(protocols).size < protocols.length || protocols.some((p) => !/^[!#$%&'*+.^_`|~\w-]+$/.test(p))) throw problem('SyntaxError', `'${url}' cannot be opened`);
    Object.assign(this, { url: to, readyState: 0, bufferedAmount: 0, protocol: '', extensions: '', binaryType: 'blob', onopen: null, onmessage: null, onerror: null, onclose: null });
    hide(this, { _$id: nextAsk++ });
    sockets.set(this._$id, this);
    ask(ASK.SOCKET, join(this._$id, 'open', to, protocols.join(', ')));
  }
  send(data) {
    if (this.readyState === 0) throw problem('InvalidStateError', 'The connection is not open yet');
    if (this.readyState !== 1) return;
    data = gather([data]);
    ask(ASK.SOCKET, this._$id + (typeof data === 'string' ? '\0text\0' + data.toWellFormed() : '\0data\0' + bytes(1, data)));
  }
  close(code, reason = '') {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) throw problem('InvalidAccessError', 'This code cannot be used');
    if (asBytes(String(reason)).length > 123) throw problem('SyntaxError', 'The reason is too long');
    if (this.readyState > 1) return;
    this.readyState = 2;
    ask(ASK.SOCKET, join(this._$id, 'close', code ?? '', reason));
  }
  static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
}
Object.assign(WebSocket.prototype, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
/** Something else that stays open: there is none yet, so it ends at once. */
class Closed extends EventTarget {
  constructor(url) { super(); this.url = String(url); this.readyState = 0; this.bufferedAmount = 0; setTimeout(() => { this.readyState = this instanceof Closed && 3; send(this, 'error'); send(this, 'close', { code: 1006, reason: '', wasClean: false }, events.CloseEvent); }, 50); }
  send() { } postMessage() { } terminate() { } close() { this.readyState = 3; }
  static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
}
/** There is no database: each attempt fails, as in private windows of other browsers. */
class IDBRequest extends EventTarget {
  onsuccess = null; onerror = null; result = undefined; source = null; transaction = null; readyState = 'pending'; error = null;
  _$fail() { setTimeout(() => { this.readyState = 'done'; this.error = problem('InvalidStateError', 'This Browser has no database'); send(this, 'error', { bubbles: true, cancelable: true }); }, 0); return this; }
}
class IDBOpenDBRequest extends IDBRequest { onblocked = null; onupgradeneeded = null; }
class IDBFactory {
  open() { return new IDBOpenDBRequest()._$fail(); } deleteDatabase() { return new IDBOpenDBRequest()._$fail(); }
  databases() { return Promise.resolve([]); } cmp(a, b) { return a < b ? -1 : +(a > b); }
}
class FileReader extends EventTarget {
  result = null; readyState = 0; error = null;
  _$read(b, how) { this.readyState = 1; setTimeout(() => { this.result = how(b); this.readyState = 2; send(this, 'load', {}, ProgressEvent); send(this, 'loadend', {}, ProgressEvent); }, 0); }
  readAsText(b) { this._$read(b, (b) => asText(b._$d)); } readAsArrayBuffer(b) { this._$read(b, (b) => asBytes(b._$d).slice().buffer); } abort() { }
  readAsDataURL(b) { this._$read(b, (b) => `data:${b.type || 'application/octet-stream'};base64,${btoa(bytes(1, asBytes(b._$d)))}`); }
}

const scrollWindow = (x, y) => { if (typeof x === 'object' && x) y = x.top; if (y !== undefined) ask(ASK.SCROLL, join('', Math.max(0, Math.round(+y || 0)))); };
// Pictures that scripts draw. They are kept outside (see `vayra_picture::canvas`), and so is all
// that decides what is painted; here it is only written down.

let nextBoard = 1, strokes = [], drawing = 0, made = 0, shownBoards = new Set();
/** Those that have changed since the Browser got them. */
const drawnOn = new Set();
const surfaces = new WeakMap();
const sendStrokes = () => { if (strokes.length) { const all = strokes.join('\0'); strokes = []; drawing = 0; ask(ASK.DRAW, all); } };
const board = (...parts) => { sendStrokes(); return ask(ASK.BOARD, join(...parts)); };
const dropped = new FinalizationRegistry((id) => { board('drop', id); });
/** `on`: the element that shows it, if there is one. */
class Surface {
  constructor(w, h, on = null) { this.id = nextBoard++; this.on = on; this.shown = false; this.context = null; dropped.register(this, this.id); this.reset(w, h); }
  reset(w, h) {
    this.w = w; this.h = h;
    // The engine does not know how much memory there is behind the numbers.
    made += w * h;
    if (made > 8e6) { made = 0; bytes(4, 0); }
    this.fine = board('new', this.id, w, h) === '1';
    this.context?._$fresh();
    this.touch();
  }
  touch() { if (this.on) drawnOn.add(this); }
}
const surfaceOf = (c) => { let s = surfaces.get(c); if (!s) surfaces.set(c, s = new Surface(c.width, c.height, c instanceof Canvas ? c : null)); return s; };

class DOMPoint { constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); } static fromPoint(p) { return new DOMPoint(p.x, p.y, p.z, p.w); } matrixTransform(m) { return DOMMatrix.fromMatrix(m).transformPoint(this); } }
/** Only for what is flat. */
const times = (m, n) => [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1], m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3], m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
class DOMMatrix {
  constructor(from) {
    let v = [1, 0, 0, 1, 0, 0];
    if (typeof from === 'string') { const f = /matrix\(([^)]*)\)/.exec(from); if (f) v = f[1].split(',').map(Number); }
    else if (from?.length === 6) v = [...from]; else if (from?.length === 16) v = [0, 1, 4, 5, 12, 13].map((i) => from[i]);
    this._$set(v);
  }
  _$set(v) { ['a', 'b', 'c', 'd', 'e', 'f'].forEach((k, i) => { this[k] = +v[i]; }); return this; }
  get _$v() { return [this.a, this.b, this.c, this.d, this.e, this.f]; }
  static fromMatrix(m = {}) { return new DOMMatrix([m.a ?? m.m11 ?? 1, m.b ?? m.m12 ?? 0, m.c ?? m.m21 ?? 0, m.d ?? m.m22 ?? 1, m.e ?? m.m41 ?? 0, m.f ?? m.m42 ?? 0]); }
  static fromFloat32Array(v) { return new DOMMatrix(v); } static fromFloat64Array(v) { return new DOMMatrix(v); }
  get is2D() { return true; } get isIdentity() { return this._$v.join() === '1,0,0,1,0,0'; }
  multiplySelf(m) { return this._$set(times(this._$v, DOMMatrix.fromMatrix(m)._$v)); }
  preMultiplySelf(m) { return this._$set(times(DOMMatrix.fromMatrix(m)._$v, this._$v)); }
  translateSelf(x = 0, y = 0) { return this._$set(times(this._$v, [1, 0, 0, 1, x, y])); }
  scaleSelf(x = 1, y = x) { return this._$set(times(this._$v, [x, 0, 0, y, 0, 0])); }
  rotateSelf(d = 0) { const r = d * Math.PI / 180, c = Math.cos(r), s = Math.sin(r); return this._$set(times(this._$v, [c, s, -s, c, 0, 0])); }
  skewXSelf(d = 0) { return this._$set(times(this._$v, [1, 0, Math.tan(d * Math.PI / 180), 1, 0, 0])); } skewYSelf(d = 0) { return this._$set(times(this._$v, [1, Math.tan(d * Math.PI / 180), 0, 1, 0, 0])); }
  invertSelf() { const { a, b, c, d, e, f } = this, k = a * d - b * c; return this._$set(k ? [d / k, -b / k, -c / k, a / k, (c * f - d * e) / k, (b * e - a * f) / k] : [NaN, NaN, NaN, NaN, NaN, NaN]); }
  transformPoint(p = {}) { const x = p.x ?? 0, y = p.y ?? 0; return new DOMPoint(this.a * x + this.c * y + this.e, this.b * x + this.d * y + this.f, p.z ?? 0, p.w ?? 1); }
  toFloat64Array() { return new Float64Array([this.a, this.b, 0, 0, this.c, this.d, 0, 0, 0, 0, 1, 0, this.e, this.f, 0, 1]); } toFloat32Array() { return new Float32Array(this.toFloat64Array()); }
  toString() { return `matrix(${this._$v.join(', ')})`; } toJSON() { return { ...this }; }
}
for (const k of ['multiply', 'translate', 'scale', 'rotate', 'skewX', 'skewY']) DOMMatrix.prototype[k] = function (...a) { return new DOMMatrix(this._$v)[k + 'Self'](...a); };
DOMMatrix.prototype.inverse = function () { return new DOMMatrix(this._$v).invertSelf(); };
for (const [k, of] of Object.entries({ m11: 'a', m12: 'b', m21: 'c', m22: 'd', m41: 'e', m42: 'f' })) Object.defineProperty(DOMMatrix.prototype, k, { get() { return this[of]; }, set(v) { this[of] = v; } });

/** What draws paths: `_$p` writes down one step. Numbers that are none make it do nothing. */
const pathSteps = {
  _$n(name, ...n) { n = n.map(Number); if (n.every(Number.isFinite)) this._$p(name, ...n); },
  moveTo(x, y) { this._$n('move', x, y); }, lineTo(x, y) { this._$n('line', x, y); }, closePath() { this._$p('close'); },
  quadraticCurveTo(a, b, x, y) { this._$n('simple', a, b, x, y); }, bezierCurveTo(a, b, c, d, x, y) { this._$n('curve', a, b, c, d, x, y); },
  arc(x, y, r, from, to, back = false) { this.ellipse(x, y, r, r, 0, from, to, back); },
  ellipse(x, y, rx, ry, turn, from, to, back = false) { if (rx < 0 || ry < 0) throw problem('IndexSizeError', 'A radius must not be negative'); this._$n('arc', x, y, rx, ry, turn, from, to, back ? 1 : 0); },
  arcTo(a, b, c, d, r) { if (r < 0) throw problem('IndexSizeError', 'A radius must not be negative'); this._$n('corner', a, b, c, d, r); },
  rect(x, y, w, h) { this._$n('rect', x, y, w, h); },
  roundRect(x, y, w, h, radii = 0) {
    x = +x; y = +y; w = +w; h = +h;
    if (![x, y, w, h].every(Number.isFinite)) return;
    let all = (Array.isArray(radii) ? radii : [radii]).map((r) => typeof r === 'object' ? [+r.x || 0, +r.y || 0] : [+r || 0, +r || 0]);
    if (!all.length || all.length > 4 || all.some((r) => r[0] < 0 || r[1] < 0)) throw new RangeError('One to four radii are needed, and none may be negative');
    all = [all[0], all[1] ?? all[0], all[2] ?? all[0], all[3] ?? all[1] ?? all[0]];
    if (w < 0) { x += w; w = -w; all = [all[1], all[0], all[3], all[2]]; }
    if (h < 0) { y += h; h = -h; all = [all[3], all[2], all[1], all[0]]; }
    const [a, b, c, d] = all, k = Math.min(1, w / (a[0] + b[0] || 1e-9), w / (c[0] + d[0] || 1e-9), h / (a[1] + d[1] || 1e-9), h / (b[1] + c[1] || 1e-9)), q = Math.PI / 2;
    this.moveTo(x + a[0] * k, y);
    [[x + w, y, b, 3, -1, 1], [x + w, y + h, c, 0, -1, -1], [x, y + h, d, 1, 1, -1], [x, y, a, 2, 1, 1]].forEach(([px, py, r, i, sx, sy]) => this.ellipse(px + sx * r[0] * k, py + sy * r[1] * k, r[0] * k, r[1] * k, 0, i * q, (i + 1) * q));
    this.closePath(); this.moveTo(x, y);
  },
};
class Path2D {
  constructor(from) { hide(this, { _$l: from instanceof Path2D ? [...from._$l] : from === undefined ? [] : ['svg', cut(from)] }); }
  _$p(...step) { this._$l.push(...step); }
  addPath(path, m) { if (m) { const v = DOMMatrix.fromMatrix(m)._$v; if (v.every(Number.isFinite)) this._$l.push('save', 'by', ...v, ...path._$l, 'restore'); } else this._$l.push(...path._$l); }
}
hide(Path2D.prototype, pathSteps);
class CanvasGradient {
  constructor(kind, values) { values = values.map(Number); if (!values.every(Number.isFinite)) throw new TypeError('These must be numbers'); hide(this, { _$k: kind, _$v: values, _$stops: [], _$id: 0 }); }
  addColorStop(at, color) {
    if (!(at >= 0 && at <= 1)) throw problem('IndexSizeError', 'The place must be between 0 and 1');
    const c = colorOf(color);
    if (!c) throw problem('SyntaxError', `'${color}' is not a color`);
    this._$stops.push(+at, c); this._$sent = false;
  }
  _$use() {
    if (!this._$id) { hide(this, { _$id: nextBoard++ }); dropped.register(this, this._$id); }
    if (!this._$sent) { strokes.push('gradient', this._$id, this._$k, ...this._$v, this._$stops.length / 2, ...this._$stops); hide(this, { _$sent: true }); }
    return this._$id;
  }
}
class CanvasPattern {
  constructor(surface, how) { hide(this, { _$s: surface, _$how: how, _$id: nextBoard++, _$m: [1, 0, 0, 1, 0, 0] }); dropped.register(this, this._$id); this._$write(); }
  _$write() { strokes.push('pattern', this._$id, this._$s.id, this._$how, ...this._$m); }
  setTransform(m) { const v = DOMMatrix.fromMatrix(m)._$v; if (v.every(Number.isFinite)) { this._$m = v; this._$write(); } }
  _$use() { return this._$id; }
}
class TextMetrics { }
const answers = new Map();
/** Answers that do not change. */
const once = (...parts) => {
  const key = parts.map(cut).join('\0');
  let answer = answers.get(key);
  if (answer === undefined) { if (answers.size > 2000) answers.clear(); answers.set(key, answer = ask(ASK.BOARD, key)); }
  return answer;
};
const colorOf = (v) => once('color', String(v));
class ImageData {
  constructor(a, b, c, d) {
    const own = typeof a === 'object';
    const width = own ? b : a, height = own ? c ?? a.length / 4 / b : b;
    if (!(width > 0 && height > 0)) throw problem('IndexSizeError', 'A picture needs a size');
    if (own && a.length !== 4 * width * height) throw problem('InvalidStateError', 'The data does not fit the size');
    Object.defineProperties(this, { width: { value: width, enumerable: true }, height: { value: height, enumerable: true }, data: { value: own ? a : new Uint8ClampedArray(4 * width * height), enumerable: true } });
    this.colorSpace = 'srgb';
  }
}
class ImageBitmap {
  constructor(surface) { hide(this, { _$s: surface }); }
  get width() { return this._$s?.w ?? 0; } get height() { return this._$s?.h ?? 0; }
  close() { this._$s = null; }
}
const fresh = () => ({ place: [1, 0, 0, 1, 0, 0], fillStyle: '#000000', strokeStyle: '#000000', globalAlpha: 1, globalCompositeOperation: 'source-over', lineWidth: 1, lineCap: 'butt', lineJoin: 'miter', miterLimit: 10, dashes: [], lineDashOffset: 0,
  font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic', imageSmoothingEnabled: true, shadowColor: 'rgba(0, 0, 0, 0)', shadowBlur: 0, shadowOffsetX: 0, shadowOffsetY: 0 });
class CanvasRenderingContext2D {
  constructor(canvas, surface, options) { hide(this, { canvas, _$s: surface, _$now: fresh(), _$saved: [], _$moved: false, _$o: { alpha: options?.alpha !== false, colorSpace: 'srgb', desynchronized: false, willReadFrequently: false } }); this._$fresh(); }
  _$fresh() { this._$now = fresh(); this._$saved = []; this._$moved = false; if (!this._$o.alpha) this._$p('fill-rect', 0, 0, this._$s.w, this._$s.h); }
  _$p(...step) {
    if (drawing !== this._$s.id) strokes.push('@', drawing = this._$s.id);
    if (this._$moved) { this._$moved = false; strokes.push('place', ...this._$now.place); }
    strokes.push(...step);
    this._$s.touch();
    if (strokes.length > 20000) sendStrokes();
  }
  getContextAttributes() { return { ...this._$o }; } isContextLost() { return false; }
  save() { if (this._$saved.length < 1000) { this._$p('save'); this._$saved.push({ ...this._$now }); } }
  restore() { const old = this._$saved.pop(); if (old) { this._$moved = false; this._$p('restore'); this._$now = old; } }
  reset() { this._$s.reset(this._$s.w, this._$s.h); }
  _$to(v) { if (v.every(Number.isFinite)) { this._$now.place = v; this._$moved = true; } }
  transform(a, b, c, d, e, f) { this._$to(times(this._$now.place, [a, b, c, d, e, f].map(Number))); }
  setTransform(a, b, c, d, e, f) { this._$to(typeof a === 'object' || a === undefined ? DOMMatrix.fromMatrix(a)._$v : [a, b, c, d, e, f].map(Number)); }
  resetTransform() { this._$to([1, 0, 0, 1, 0, 0]); } getTransform() { return new DOMMatrix(this._$now.place); }
  translate(x, y) { this.transform(1, 0, 0, 1, x, y); } scale(x, y) { this.transform(x, 0, 0, y, 0, 0); } rotate(r) { const c = Math.cos(r), s = Math.sin(r); this.transform(c, s, -s, c, 0, 0); }
  beginPath() { this._$p('begin'); }
  _$with(path, f) { if (path instanceof Path2D) { this._$p('(', ...path._$l); try { return f(); } finally { this._$p(')'); } } return f(); }
  fill(path, rule) { this._$with(path, () => this._$p('fill', (path instanceof Path2D ? rule : path) === 'evenodd' ? 'evenodd' : 'nonzero')); }
  stroke(path) { this._$with(path, () => this._$p('stroke')); }
  clip(path, rule) { this._$with(path, () => this._$p('clip', (path instanceof Path2D ? rule : path) === 'evenodd' ? 'evenodd' : 'nonzero')); }
  _$inside(line, a) { const path = a[0] instanceof Path2D ? a.shift() : null; return this._$with(path, () => { this._$p(); return board('inside', this._$s.id, +a[0], +a[1], a[2] ?? 'nonzero', line) === '1'; }); }
  isPointInPath(...a) { return this._$inside(0, a); } isPointInStroke(...a) { return this._$inside(1, a); }
  fillRect(x, y, w, h) { this._$n('fill-rect', x, y, w, h); } strokeRect(x, y, w, h) { this._$n('stroke-rect', x, y, w, h); } clearRect(x, y, w, h) { this._$n('clear', x, y, w, h); }
  _$text(how, text, x, y, most) { const n = [x, y, most ?? 1e9].map(Number); if (n.every(Number.isFinite)) this._$p(how, cut(text).toWellFormed().replace(/[\t\n\v\f\r]/g, ' '), ...n); }
  fillText(text, x, y, most) { this._$text('fill-text', text, x, y, most); } strokeText(text, x, y, most) { this._$text('stroke-text', text, x, y, most); }
  measureText(text) {
    const now = this._$now, [width, left, right, up, down] = (once('measure', now.font, cut(text).toWellFormed()) ?? '0 0 0 0 0').split(' ').map(Number), size = parseFloat(/([\d.]+)px/.exec(once('font', now.font) ?? '')?.[1] ?? 10);
    const by = /^(center)$/.test(now.textAlign) ? width / 2 : /^(right|end)$/.test(now.textAlign) ? width : 0;
    return Object.assign(new TextMetrics(), { width, actualBoundingBoxLeft: left + by, actualBoundingBoxRight: right - by, actualBoundingBoxAscent: up, actualBoundingBoxDescent: down, fontBoundingBoxAscent: size * 0.905, fontBoundingBoxDescent: size * 0.212, emHeightAscent: size * 0.8, emHeightDescent: size * 0.2, alphabeticBaseline: 0, hangingBaseline: size * 0.725, ideographicBaseline: -size * 0.212 });
  }
  setLineDash(l) { l = [...l].map(Number); if (l.every((n) => Number.isFinite(n) && n >= 0)) { this._$now.dashes = l.length % 2 ? [...l, ...l] : l; this._$p('dashes', l.join(' ')); } }
  getLineDash() { return [...this._$now.dashes]; }
  drawImage(from, ...n) {
    const s = sourceOf(from);
    n = n.map(Number);
    if (![2, 4, 8].includes(n.length)) throw new TypeError('Two, four or eight numbers are needed');
    if (!s || !n.every(Number.isFinite)) return;
    if (n.length === 2) n.push(s.w, s.h);
    this._$p('image', s.id, ...n.length === 8 ? n : [0, 0, s.w, s.h, ...n]);
  }
  createLinearGradient(a, b, c, d) { return new CanvasGradient('line', [a, b, c, d, 0, 0]); }
  createRadialGradient(...v) { if (v[2] < 0 || v[5] < 0) throw problem('IndexSizeError', 'A radius must not be negative'); return new CanvasGradient('circles', v.slice(0, 6)); }
  createConicGradient(from, x, y) { return new CanvasGradient('turn', [from, x, y, 0, 0, 0]); }
  createPattern(from, how) {
    how = how || 'repeat';
    if (!/^(repeat|repeat-x|repeat-y|no-repeat)$/.test(how)) throw problem('SyntaxError', `'${how}' is not known`);
    const s = sourceOf(from);
    return s ? new CanvasPattern(s, how) : null;
  }
  createImageData(a, b) { return typeof a === 'object' ? new ImageData(a.width, a.height) : new ImageData(Math.abs(a | 0), Math.abs(b | 0)); }
  getImageData(x, y, w, h) {
    [x, y, w, h] = [x, y, w, h].map((n) => Math.trunc(+n) || 0);
    if (!w || !h) throw problem('IndexSizeError', 'A picture needs a size');
    if (w < 0) { x += w; w = -w; } if (h < 0) { y += h; h = -h; }
    const data = board('get', this._$s.id, x, y, w, h);
    if (data === null) throw new RangeError('This picture is too large');
    return new ImageData(new Uint8ClampedArray(bytes(0, data).buffer), w, h);
  }
  putImageData(from, x, y, left = 0, top = 0, w = from.width, h = from.height) {
    if (w < 0) { left += w; w = -w; } if (h < 0) { top += h; h = -h; }
    sendStrokes();
    const d = from.data;
    ask(ASK.BOARD, join('put', this._$s.id, x | 0, y | 0, from.width, left, top, w, h) + '\0' + bytes(1, new Uint8Array(d.buffer, d.byteOffset, d.byteLength)));
    this._$s.touch();
  }
  drawFocusIfNeeded() { } scrollPathIntoView() { }
}
hide(CanvasRenderingContext2D.prototype, pathSteps);
{
  const value = (name, read, write) => Object.defineProperty(CanvasRenderingContext2D.prototype, name, { get() { return this._$now[name]; }, set(v) { v = read(v); if (v !== undefined && v !== this._$now[name]) { this._$now[name] = v; write(this, v); } }, configurable: true, enumerable: true });
  const number = (name, step, fits) => value(name, (v) => { v = +v; return Number.isFinite(v) && fits(v) ? v : undefined; }, (c, v) => c._$p(step, v));
  const word = (name, step, all) => { all = all.split(' '); value(name, (v) => all.includes(String(v)) ? String(v) : undefined, (c, v) => c._$p(step, v)); };
  const paint = (name, step) => Object.defineProperty(CanvasRenderingContext2D.prototype, name, { get() { return this._$now[name]; }, configurable: true, enumerable: true, set(v) {
    if (v instanceof CanvasGradient || v instanceof CanvasPattern) { this._$now[name] = v; const id = v._$use(); this._$p(step + '-with', id); return; }
    const c = colorOf(v);
    if (c && c !== this._$now[name]) { this._$now[name] = c; this._$p(step + '-color', c); }
  } });
  const shadow = (c) => { const n = c._$now; c._$p('shadow', n.shadowColor, n.shadowBlur, n.shadowOffsetX, n.shadowOffsetY); };
  paint('fillStyle', 'fill'); paint('strokeStyle', 'stroke');
  number('globalAlpha', 'alpha', (v) => v >= 0 && v <= 1); number('lineWidth', 'width', (v) => v > 0); number('miterLimit', 'most', (v) => v > 0); number('lineDashOffset', 'dash-start', () => true);
  word('globalCompositeOperation', 'mode', 'source-over source-in source-out source-atop destination-over destination-in destination-out destination-atop xor copy lighter multiply screen overlay darken lighten color-dodge color-burn hard-light soft-light difference exclusion');
  word('lineCap', 'cap', 'butt round square'); word('lineJoin', 'join', 'miter round bevel'); word('textAlign', 'align', 'start end left right center'); word('textBaseline', 'line-at', 'alphabetic top hanging middle ideographic bottom');
  value('font', (v) => once('font', String(v)) ? String(v) : undefined, (c, v) => c._$p('font', cut(v)));
  value('imageSmoothingEnabled', Boolean, (c, v) => c._$p('smooth', v ? 1 : 0));
  value('shadowColor', (v) => colorOf(v) ?? undefined, shadow); value('shadowBlur', (v) => +v >= 0 && +v < 1e6 ? +v : undefined, shadow);
  for (const k of ['shadowOffsetX', 'shadowOffsetY']) value(k, (v) => Number.isFinite(+v) ? +v : undefined, shadow);
  for (const [k, v] of Object.entries({ imageSmoothingQuality: 'low', direction: 'ltr', filter: 'none', letterSpacing: '0px', wordSpacing: '0px', fontKerning: 'auto' })) CanvasRenderingContext2D.prototype[k] = v;
}
const pngOf = (c) => { const s = surfaceOf(c); return s.w && s.h ? board('png', s.id) : null; };
const canvasMethods = {
  getContext(kind, options) {
    if (kind !== '2d') return null;
    const s = surfaceOf(this);
    return s.context ??= new CanvasRenderingContext2D(this, s, options);
  },
};
hide(Canvas.prototype, { ...canvasMethods,
  toDataURL() { const png = pngOf(this); return png === null ? 'data:,' : 'data:image/png;base64,' + btoa(png); },
  toBlob(f) { const png = pngOf(this); setTimeout(() => f(png === null ? null : new Blob([bytes(0, png)], { type: 'image/png' })), 0); },
  transferControlToOffscreen() { throw problem('NotSupportedError', 'There are no workers'); }, captureStream() { throw problem('NotSupportedError', 'This Browser records nothing'); },
});
class OffscreenCanvas extends EventTarget {
  constructor(w, h) { super(); hide(this, { _$w: w >>> 0, _$h: h >>> 0 }); }
  get width() { return this._$w; } set width(v) { this._$w = v >>> 0; surfaces.get(this)?.reset(this._$w, this._$h); }
  get height() { return this._$h; } set height(v) { this._$h = v >>> 0; surfaces.get(this)?.reset(this._$w, this._$h); }
  convertToBlob() { const png = pngOf(this); return png === null ? Promise.reject(problem('IndexSizeError', 'There is nothing in it')) : Promise.resolve(new Blob([bytes(0, png)], { type: 'image/png' })); }
  transferToImageBitmap() { const s = part(surfaceOf(this)); surfaceOf(this).reset(this._$w, this._$h); return new ImageBitmap(s); }
}
hide(OffscreenCanvas.prototype, canvasMethods);
/** A copy of a part of a picture. */
const part = (s, x = 0, y = 0, w = s.w, h = s.h) => { const to = new Surface(Math.abs(w), Math.abs(h)); strokes.push('@', to.id, 'image', s.id, x, y, w, h, 0, 0, to.w, to.h); drawing = to.id; return to; };
/** Reads a file; null if it is no picture. */
const decoded = (data) => {
  if (data === null) return null;
  const s = new Surface(0, 0), size = ask(ASK.BOARD, `decode\0${s.id}\0` + bytes(1, asBytes(data)));
  if (size === null) return null;
  [s.w, s.h] = size.split(' ').map(Number);
  made += s.w * s.h;
  return s;
};
const fromDataUrl = (url) => { try { const at = url.indexOf(','), text = unescape(url.slice(at + 1)); return /;base64$/i.test(url.slice(0, at)) ? bytes(0, atob(text.replace(/\s/g, ''))) : bytes(0, text); } catch { return null; } };
const pictures = new Map();
/** The pixels of a picture from the web, which are only for this page if its server says so. */
const pictureAt = (url, done) => {
  let pic = pictures.get(url);
  if (!pic) {
    pic = { url, waits: true, surface: null, then: [], id: 0 };
    if (pictures.size > 100) pictures.delete(pictures.keys().next().value);
    pictures.set(url, pic);
    const come = (data) => { pic.surface = decoded(data); pic.waits = false; if (!pic.surface) pictures.delete(url); for (const f of pic.then.splice(0)) f(); };
    if (/^data:/i.test(url)) come(fromDataUrl(url));
    else if (/^blob:/i.test(url)) come(blobs.get(url)?._$d ?? null);
    else if (!allowed('picture', url)) come(null);
    else { pic.id = nextAsk; load('GET', url, [], '', 'picture', (a) => come(a && a.status >= 200 && a.status < 300 ? a.data : null)); }
  }
  if (pic.waits) pic.then.push(done); else done();
  return pic;
};
const hasCanvas = () => nextBoard > 1 || !!document.getElementsByTagName('canvas').length;
const loadPicture = (img) => {
  const url = img.src;
  // Those on the page are loaded by the Browser.
  if (img.isConnected || !hasCanvas()) { if (img._$pic) img._$pic = null; setTimeout(() => send(img, 'load'), 20); return; }
  hide(img, { _$pic: { waits: true } });
  const pic = pictureAt(url, () => setTimeout(() => {
    if (img.src !== url) return;
    hide(img, { _$pic: pic });
    let own = true;
    try { own = !/^http/.test(url) || new URL(url).origin === here.origin; } catch { }
    if (!pic.surface && !own) log('This picture is from another site that does not allow to draw it:', url);
    send(img, pic.surface || !own ? 'load' : 'error');
  }, 0));
};
/** Where the pixels of something are, if there are any yet. */
const sourceOf = (from) => {
  let s = null;
  if (from instanceof Canvas || from instanceof OffscreenCanvas) {
    s = surfaceOf(from);
    if (!s.w || !s.h) throw problem('InvalidStateError', 'There is nothing in it');
  } else if (from instanceof ImageBitmap) {
    s = from._$s;
    if (!s) throw problem('InvalidStateError', 'It is closed');
  } else if (from instanceof Image) {
    if (!from._$pic && from.src) {
      const pic = pictureAt(from.src, () => { });
      while (pic.waits && pic.id) { const answer = ask(ASK.WAIT, String(pic.id)); if (answer === null) break; tell.ANSWER(...split(answer, counts.ANSWER)); }
      hide(from, { _$pic: pic });
    }
    s = from._$pic?.surface ?? null;
  } else if (!(from instanceof Media)) throw new TypeError('This cannot be drawn');
  return s;
};
const createImageBitmap = async (from, x, y, w, h) => {
  let s = null;
  if (from instanceof Blob) s = decoded(from._$d);
  else if (from instanceof ImageData) { s = new Surface(from.width, from.height); new CanvasRenderingContext2D(null, s).putImageData(from, 0, 0); }
  else s = sourceOf(from);
  if (!s) throw problem('InvalidStateError', 'This is no picture');
  return new ImageBitmap(typeof x === 'number' ? part(s, x, y, w, h) : from instanceof Blob || from instanceof ImageData ? s : part(s));
};

class Window extends EventTarget { }
Object.setPrototypeOf(g, Window.prototype);
hide(g, {
  window: g, self: g, top: g, parent: g, frames: g, opener: null, frameElement: null, length: 0, name: '', closed: false, isSecureContext: true, origin: '', document, navigator, customElements, localStorage, sessionStorage, console, crypto,
  ...events, Storage: class Storage { }, MediaQueryList, PerformanceObserver, PerformanceEntry: class PerformanceEntry { }, CSSStyleSheet, StyleSheet: CSSStyleSheet, CSSLayerBlockRule: class CSSLayerBlockRule { }, IDBRequest, IDBOpenDBRequest, IDBFactory, indexedDB: new IDBFactory(), FileReader, WebSocket, EventSource: Closed, Worker: Closed, SVGAElement: class SVGAElement extends SVGElement { }, SVGAnimatedString: class SVGAnimatedString { },
  Window, Navigator: class Navigator { }, Selection: class Selection { }, MutationRecord: class MutationRecord { }, DOMStringMap: class DOMStringMap { }, DataTransfer: class DataTransfer { }, FileList: class FileList { }, CustomElementRegistry: class CustomElementRegistry { },
  IntersectionObserverEntry, ResizeObserverEntry: class ResizeObserverEntry { }, SVGSVGElement: SVGElement, SVGGraphicsElement: SVGElement, MathMLElement: class MathMLElement extends Element { }, XMLDocument, NodeIterator: TreeWalker,
  history: new History(), Intl, CSS: { supports: () => false, escape: (t) => String(t).replace(/[^-\w\u0080-\uFFFF]/g, '\\$&').replace(/^\d/, (d) => `\\3${d} `) },
  Event, CustomEvent, UIEvent, MouseEvent, PointerEvent, KeyboardEvent, FocusEvent, InputEvent, SubmitEvent, ErrorEvent, MessageEvent, PopStateEvent, HashChangeEvent, ProgressEvent, StorageEvent, TransitionEvent, AnimationEvent, EventTarget,
  Node, NodeList, HTMLCollection, HTMLAllCollection, CharacterData, Text, Comment, CDATASection, ProcessingInstruction, Attr, Element, HTMLElement, SVGElement, Document, HTMLDocument, DocumentType, DocumentFragment, ShadowRoot, DOMTokenList, CSSStyleDeclaration, DOMRect, DOMRectReadOnly: DOMRect,
  TimeRanges, TextTrack, TextTrackCue, VTTCue, TextTrackList, AudioTrackList, VideoTrackList, MediaError, MediaSource, SourceBuffer, SourceBufferList: buffersClass, CanvasRenderingContext2D, OffscreenCanvasRenderingContext2D: class OffscreenCanvasRenderingContext2D { }, OffscreenCanvas, Path2D, CanvasGradient, CanvasPattern, ImageData, ImageBitmap, TextMetrics, createImageBitmap, DOMMatrix, DOMMatrixReadOnly: DOMMatrix, DOMPoint, DOMPointReadOnly: DOMPoint,
  MutationObserver, IntersectionObserver, ResizeObserver, DOMParser, XMLSerializer, TreeWalker, NodeFilter, Range, URL, URLSearchParams, Location, History, Headers, Request, Response, Blob, File, FormData, ReadableStream, AbortController, AbortSignal,
  XMLHttpRequest, fetch, TextEncoder, TextDecoder, btoa, atob, MessageChannel, MessagePort, BroadcastChannel, structuredClone: (v) => copy(v), matchMedia, getComputedStyle, getSelection: () => selection,
  setTimeout, setInterval, clearTimeout, clearInterval: clearTimeout, requestAnimationFrame: frame, cancelAnimationFrame: clearTimeout, requestIdleCallback: (f) => addTimer(() => f({ didTimeout: false, timeRemaining: () => 20 }), 50, [], false), cancelIdleCallback: clearTimeout,
  alert: say, confirm: (t) => { say(`${t} (the Browser answered no)`); return false; }, prompt: (t) => { say(t); return null; }, print() { }, stop() { }, focus() { }, blur() { }, close() { }, postMessage: (data) => { setTimeout(() => send(g, 'message', { data, origin: here.origin, source: g }, MessageEvent), 0); },
  open: (a, name) => { if (a) open(a, name === '_self' ? false : /^_(top|parent)$/.test(name) ? 3 : 2); return null; }, scrollTo: scrollWindow, scroll: scrollWindow, scrollBy: (x, y) => scrollWindow(0, scroll.y + (typeof x === 'object' ? x.top : y)),
  reportError: fault, Option: function (text = '', value, _, selected) { const o = make('option'); o.text = text; if (value !== undefined) o.value = value; if (selected) o.selected = true; return o; },
  Image: function (w, h) { const n = make('img'); if (w) n.width = w; if (h) n.height = h; return n; }, Audio: function (src) { const n = make('audio'); if (src) n.src = src; return n; },
  screen: { width: 1280, height: 720, availWidth: 1280, availHeight: 720, colorDepth: 24, pixelDepth: 24, orientation: { type: 'landscape-primary', angle: 0, addEventListener() { } } }, devicePixelRatio: 1, screenX: 0, screenY: 0, visualViewport: Object.assign(new EventTarget(), { scale: 1, offsetTop: 0, offsetLeft: 0 }),
});
g.Option.prototype = Option.prototype; g.Image.prototype = Image.prototype;
Object.defineProperty(g, 'location', { get: () => location, set: (v) => open(v, false), configurable: false });
for (const [k, f] of Object.entries({ innerWidth: () => scroll.w, innerHeight: () => scroll.h, outerWidth: () => scroll.w, outerHeight: () => scroll.h, scrollX: () => scroll.x, scrollY: () => scroll.y, pageXOffset: () => scroll.x, pageYOffset: () => scroll.y })) Object.defineProperty(g, k, { get: f, set() { }, configurable: true });
if (!g.performance) hide(g, { performance: { now: () => Date.now() } });
for (const k of ['mark', 'measure', 'clearMarks', 'clearMeasures']) performance[k] ??= () => ({});
for (const k of ['getEntriesByType', 'getEntriesByName', 'getEntries']) performance[k] ??= () => [];
performance.timing ??= { navigationStart: Date.now() }; performance.navigation ??= { type: 0 };

// What the user does.

let entered = null, over = null, held = null;
const mouseAt = (n, x, y) => {
  const box = boxes.get(n?._$k) ?? [0, 0];
  return { clientX: +x - scroll.x, clientY: +y - scroll.y, pageX: +x, pageY: +y, x: +x - scroll.x, y: +y - scroll.y, offsetX: +x - box[0], offsetY: +y - box[1], composed: true, view: g };
};
/** The page does not want that text becomes a program. */
const noEval = () => {
  const no = function () { throw new EvalError('refused by the policy of the page'); };
  for (const f of [function () { }, async function () { }, function* () { }, async function* () { }]) {
    const proto = Object.getPrototypeOf(f), F = function () { no(); };
    F.prototype = proto;
    Object.defineProperty(proto, 'constructor', { value: F, configurable: false, writable: false });
    if (proto === Function.prototype) hide(g, { Function: F });
  }
  hide(g, { eval: no });
};
const focusOn = (n, tell) => {
  const old = active;
  if (old === n) return;
  active = null;
  if (old?.isConnected) {
    if (entered !== null && old.value !== entered) send(old, 'change', { bubbles: true });
    send(old, 'blur', { relatedTarget: n }, FocusEvent); send(old, 'focusout', { bubbles: true, relatedTarget: n }, FocusEvent);
  }
  active = n; entered = n?.value ?? null; version++;
  if (n) { send(n, 'focus', { relatedTarget: old }, FocusEvent); send(n, 'focusin', { bubbles: true, relatedTarget: old }, FocusEvent); }
};
/** Clicks on an element. Whether what usually follows is still to be done. */
const press = (n, at) => {
  const mouse = { bubbles: true, cancelable: true, composed: true, view: g, detail: 1, ...at };
  const box = n.closest('input,button,a,label,summary,select');
  if (box?.disabled) return false;
  const check = box?._$tag === 'input' && /^(checkbox|radio)$/.test(box.type) ? box : null, before = check?.checked;
  if (check) check.checked = check.type === 'radio' || !before;
  if (!send(n, 'click', mouse, PointerEvent)) { if (check) check.checked = before; return false; }
  if (check) { if (check.checked !== before) { send(check, 'input', { bubbles: true }); send(check, 'change', { bubbles: true }); } return false; }
  if (box?._$tag === 'label') {
    const c = box.control;
    if (!c || c.contains(n)) return true;
    if (/^(checkbox|radio|submit|button)$/.test(c.type)) { c.click(); return false; }
    return true;
  }
  const form = /^(button|input)$/.test(box?._$tag) ? box.form : null;
  if (form && box.type === 'reset') { form.reset(); return false; }
  if (form && /^(submit|image)$/.test(box.type)) return (form.noValidate || box._$a.has('formnovalidate') || form.reportValidity()) && send(form, 'submit', { bubbles: true, cancelable: true, submitter: box }, SubmitEvent);
  if (box?._$tag === 'a' && box._$a.has('href')) {
    const href = box._$a.get('href').trim();
    if (/^javascript:/i.test(href)) { runLink(href); return false; }
    if (href[0] === '#') { attempt(() => { const to = new URL(href, here); if (to._$hash) toHash(to, false); }); return href === '#'; }
  }
  return true;
};
/** What usually follows a click, if a script did it. */
const follow = (n) => {
  const box = n.closest('input,button,a,summary');
  if (box?._$tag === 'a' && box._$a.has('href')) open(box.href, ({ _blank: 2, _top: 3, _parent: 3 })[box._$a.get('target')] ?? false);
  else if (box?._$tag === 'summary') box._$p.toggleAttribute('open');
  else if (box?.form && /^(submit|image)$/.test(box.type)) { flush(); ask(ASK.SUBMIT, join(box.form._$k, box._$k)); }
};

// To the Browser.

let shownKey = 0, boxedKey = 0;
const MAX_NODES = 50000;
const flush = () => {
  if (dirty) sendPage();
  sendStrokes();
  for (const s of drawnOn) if (s.shown || s.on?.isConnected && byKey.has(s.on._$k)) { ask(ASK.BOARD, join('show', s.id, s.on._$k, s.shown ? 0 : 1)); s.shown = true; }
  drawnOn.clear();
};
const sendPage = () => {
  dirty = false; arranging = true;
  // In pieces: a whole page at once would need many times its memory.
  let count = 0, out = [];
  byKey.clear();
  const add = (n, parent) => {
    if (out.length > 4000) { ask(ASK.PART, out.join('\0') + '\0'); out = []; }
    if (n.nodeType === 3) { if (count < MAX_NODES) { count++; out.push(parent, n._$k, '', cut(n._$t)); } return; }
    if (n.nodeType !== 1 || count >= MAX_NODES) return;
    const tag = n._$tag;
    // What is in it is only for browsers without scripts.
    if (tag === 'noscript') return;
    if (tag === 'slot' && n.getRootNode()._$host) {
      const given = givenTo(n);
      for (const c of given.length ? given : n._$c) add(c, parent);
      return;
    }
    const me = ++count;
    byKey.set(n._$k, n);
    if (tag === 'canvas') { const s = surfaces.get(n); if (s) { shownBoards.add(s); if (!s.shown) drawnOn.add(s); } }
    const attrs = [];
    for (const [k, v] of n._$a) if (k !== 'checked' && k !== 'selected' || !/^(input|option)$/.test(tag)) attrs.push(k, cut(v));
    if (tag === 'input' && n.checked) attrs.push('checked', '');
    if (tag === 'option' && n.selected) attrs.push('selected', '');
    if (n._$value !== undefined) attrs.push('vayra-value', cut(n._$value));
    out.push(parent, n._$k, tag, attrs.length / 2, ...attrs);
    if (tag === 'script' || tag === 'template') return;
    const host = tag === 'style' && n.getRootNode()._$host;
    // The shadow is part of the page here, so its rules need the name of its element.
    if (host && ++count) return void out.push(me, nextKey++, '', cut(textOf(n)).replace(/:host\(([^()]*(?:\([^()]*\))?[^()]*)\)/g, (_, s) => (/^[\w*]/.test(s) ? '' : host._$tag) + s).replace(/:host\b(?!-)/g, host._$tag).replace(/::slotted\(([^()]*)\)/g, `${host._$tag} $1`));
    for (const c of (n._$shadow ?? n)._$c) add(c, me);
  };
  const root = document.documentElement, had = shownBoards;
  shownBoards = new Set();
  if (root) add(root, 0);
  // Those that are gone are forgotten by the Browser.
  for (const s of had) if (!shownBoards.has(s)) { s.shown = false; drawnOn.delete(s); }
  shownKey = nextKey;
  ask(ASK.SHOW, out.join('\0'));
};

const find = (key) => byKey.get(+key);
const typed = { key: '', bubbles: true, cancelable: true, view: g };
const tell = {
  // Address, size of the window, what was stored, HTML.
  START(text) {
    const parts = new Parts(text);
    here = steps[0].url = new URL(parts.next());
    scroll.w = +parts.next(); scroll.h = +parts.next();
    const depth = +parts.next();
    if (depth) { g.parent = new FrameWindow('parent'); g.top = depth === 1 ? g.parent : new FrameWindow('top'); }
    hide(g, { origin: here.origin, isSecureContext: here.protocol === 'https:' });
    for (let count = +parts.next(); count > 0; count--) { const k = parts.next(); localStorage._$all.set(k, parts.next()); }
    const doctype = new DocumentType();
    doctype._$p = document; document._$c.push(doctype);
    for (const n of build(parts, true)) { n._$p = document; document._$c.push(n); }
    complete(document);
    for (const n of elementsBelow(document, () => true)) { byKey.set(n._$k, n); }
    shownKey = nextKey;
    policed = ask(ASK.ALLOWED, 'any') === '0';
    if (!allowed('eval')) noEval();
  },
  // The scripts of the page, now that the text of the page is no longer needed.
  RUN() {
    const scripts = elementsBelow(document, (n) => n._$tag === 'script' && (isScript(n) || n._$a.get('type') === 'importmap'));
    for (const n of scripts) n._$own = true;
    const want = (n, name) => { const url = absolute(n._$a.get(name)); if (!policed || ask(ASK.ALLOWED, join('script', url, n.nonce)) === '1') ask(ASK.WANT, url); };
    for (const n of scripts) if (n._$a.has('src') && !n._$a.has('nomodule')) want(n, 'src');
    // Else those that a module needs come one after the other.
    for (const n of elementsBelow(document, (n) => n._$tag === 'link' && n._$a.get('rel') === 'modulepreload' && n._$a.has('href')).slice(0, 60)) want(n, 'href');
    dirty = true;
    // Those that may wait come after the others, as on a page that is still being read.
    const waits = (n) => n._$a.has('src') && (n._$a.has('defer') || n._$a.has('async')) || /^module$/i.test(n._$a.get('type') ?? '');
    booting = false; later.running = true;
    for (const n of [...scripts.filter((n) => !waits(n)), ...scripts.filter(waits)]) if (n.isConnected) startScript(n);
    later.running = false;
    document.readyState = 'interactive'; send(document, 'readystatechange');
    send(document, 'DOMContentLoaded', { bubbles: true });
  },
  // When the pictures and styles would be there.
  LOADED() {
    for (const n of elementsBelow(document, (n) => n instanceof Media)) if (n.preload !== 'none' && (n.preload || n.autoplay)) { loadMedia(n, false); if (n.autoplay) n.play().catch(() => { }); }
    document.readyState = 'complete'; send(document, 'readystatechange'); send(g, 'load'); send(g, 'pageshow'); },
  CLICK(key, x, y) {
    const n = find(key);
    if (!n?.isConnected) return '0';
    const at = { ...mouseAt(n, x, y), bubbles: true, cancelable: true };
    send(n, 'pointerdown', at, PointerEvent); send(n, 'mousedown', at, MouseEvent);
    const f = n.closest('input,textarea,select,button,a');
    focusOn(f, false);
    send(n, 'pointerup', at, PointerEvent); send(n, 'mouseup', at, MouseEvent);
    return press(n, at) ? '1' : '0';
  },
  MOVE(key, x, y) {
    const n = (key && find(key)) || null, old = over?.isConnected ? over : null;
    const at = mouseAt(n, x, y), up = { ...at, bubbles: true, cancelable: true };
    // For the mouse, and for what stands for any pointer.
    const both = (n, type, how) => { send(n, 'pointer' + type, how, PointerEvent); send(n, 'mouse' + type, how, MouseEvent); };
    const around = (n, not) => { const all = []; for (; n && n !== document && !n.contains(not); n = n.parentElement) all.push(n); return all; };
    over = n;
    if (n !== old) {
      if (old) { both(old, 'out', { ...up, relatedTarget: n }); for (const o of around(old, n)) both(o, 'leave', { ...at, relatedTarget: n }); }
      if (n) { both(n, 'over', { ...up, relatedTarget: old }); for (const o of around(n, old).reverse()) both(o, 'enter', { ...at, relatedTarget: old }); }
    }
    if (n?.isConnected) both(n, 'move', up);
  },
  DRAG(what, key, x, y) {
    const n = find(key);
    if (!n?.isConnected) return;
    const at = { ...mouseAt(n, x, y), bubbles: true, cancelable: true, buttons: what === 'up' ? 0 : 1 };
    send(n, 'pointer' + what, at, PointerEvent); send(n, 'mouse' + what, at, MouseEvent);
    if (what === 'down') { held = n; focusOn(n.closest('[tabindex]'), false); }
    if (what === 'up' && held === n) send(n, 'click', at, PointerEvent);
  },
  SEEN() { arranging = false; lookAgain(); },
  POSTED(kind, from, origin, data) {
    const n = /^\d+$/.test(from) ? find(from) : null;
    if (kind === 'load') { if (n) send(n, 'load'); return; }
    const source = n ? n.contentWindow : from === 'parent' ? g.parent : null;
    let type = 'message', value = null;
    try { value = unpack(data); } catch { type = 'messageerror'; }
    send(g, type, { data: value, origin, source }, MessageEvent);
  },
  MEDIA(key, what, a, b, c, d, e) {
    const n = heard.get(+key) ?? find(key);
    if (!n || !(n instanceof Media)) return;
    const m = mediaOf(n);
    // The user may have pressed its controls before a script did anything.
    if (!m.url) { m.url = mediaUrl(n); heard.set(n._$k, n); }
    if (what === 'ready' && m.source && m.ready) {
      // The quality has changed, or the length.
      const size = [+b || 0, +c || 0];
      if (size + '' !== m.size + '') { m.size = size; send(n, 'resize'); }
    } else if (what === 'ready' && m.source) {
      if (Number.isNaN(m.source._$length)) m.source._$length = a === '' ? Infinity : +a / 1000;
      m.length = m.source._$length; m.ready = 1; m.size = [+b || 0, +c || 0];
      for (const e of [...(m.size[0] ? ['resize'] : []), 'durationchange', 'loadedmetadata']) send(n, e);
    } else if (what === 'state' && m.source) {
      const was = m.ready;
      m.ready = +a;
      if (m.goal >= 0 && m.ready > 1 && m.goal === +b) { m.goal = -1; send(n, 'timeupdate'); send(n, 'seeked'); }
      for (const [i, e] of [[2, 'loadeddata'], [3, 'canplay'], [4, 'canplaythrough']]) if (was < i && m.ready >= i && !(i === 2 && m.shown)) { if (i === 2) m.shown = true; send(n, e); }
    } else if (what === 'fed') {
      m.source?._$told(a, b, c, d, e);
    } else if (what === 'ready') {
      m.length = a === '' ? Infinity : +a / 1000; m.ready = 4; m.size = [+b || 0, +c || 0];
      for (const e of [...(m.size[0] ? ['resize'] : []), 'durationchange', 'loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough']) send(n, e);
    } else if (what === 'time') {
      const on = b === '1', was = m.on;
      if (b === '2') {
        m.at = +a / 1000; m.on = false;
        if (!m.waits) { m.waits = true; if (m.ready > 0) send(n, 'waiting'); }
        return;
      }
      m.waits = false;
      if (Math.abs(+a / 1000 - m.at) > 0.001 || on || !m.paused) { m.at = +a / 1000; m.since = now(); }
      m.on = on;
      if (on && m.paused) { m.paused = false; m.ended = false; send(n, 'play'); }
      if (on && !was) { send(n, 'playing'); for (const [yes] of m.done.splice(0)) yes(); }
      if (!on && was && !m.paused) { m.paused = true; send(n, 'pause'); }
      if (on) send(n, 'timeupdate');
    } else if (what === 'ended') {
      m.on = false; m.at = m.length || m.at;
      send(n, 'timeupdate');
      if (n.loop) { m.at = 0; ask(ASK.MEDIA, join(key, 'play')); return; }
      m.ended = true; m.paused = true;
      send(n, 'pause'); send(n, 'ended');
    } else if (what === 'failed') {
      m.error = new MediaError(m.source && m.ready ? 3 : 4, a); m.paused = true; m.ready = 0;
      if (m.source) letGo(m);
      silence(n, m, problem('NotSupportedError', a));
      send(n, 'error');
    } else if (what === 'refused') {
      m.paused = true;
      silence(n, m, problem('NotAllowedError', 'The user has not done anything on this page yet'));
      send(n, 'pause');
    } else if (what === 'gone') { m.gone = true; if (m.source) { letGo(m); m.error = new MediaError(3, 'it had to make room'); send(n, 'error'); } }
  },
  INPUT(key, text) {
    const n = find(key);
    if (!n) return;
    if (active !== n) focusOn(n, false);
    const old = n.value;
    if (old === text) return;
    const data = text.startsWith(old) ? text.slice(old.length) : null, key1 = data?.length === 1 ? data : 'Unidentified', k = { ...typed, key: key1, keyCode: key1.length === 1 ? key1.toUpperCase().charCodeAt(0) : 229 };
    k.which = k.keyCode;
    send(n, 'keydown', k, KeyboardEvent);
    n.value = text;
    send(n, 'input', { bubbles: true, data, inputType: data ? 'insertText' : 'deleteContentBackward' }, InputEvent);
    send(n, 'keyup', k, KeyboardEvent);
  },
  // Enter in a field: `1` if the form is to be sent.
  ENTER(key) {
    const n = find(key), k = { ...typed, key: 'Enter', code: 'Enter', keyCode: 13, which: 13 };
    if (!n) return '0';
    const go = send(n, 'keydown', k, KeyboardEvent) && send(n, 'keypress', k, KeyboardEvent);
    send(n, 'keyup', k, KeyboardEvent);
    if (!go) return '0';
    if (entered !== null && n.value !== entered) { entered = n.value; send(n, 'change', { bubbles: true }); }
    const form = n.form;
    if (!form) return '0';
    const by = form.elements.find((b) => /^(button|input)$/.test(b._$tag) && /^(submit|image)$/.test(b.type));
    return (by ? press(by, {}) : form.reportValidity() && send(form, 'submit', { bubbles: true, cancelable: true }, SubmitEvent)) ? '1' : '0';
  },
  KEY(name, code) {
    const n = document.activeElement ?? document.documentElement, k = { ...typed, key: name, code: name.length === 1 ? 'Key' + name.toUpperCase() : name, keyCode: +code, which: +code };
    send(n, 'keydown', k, KeyboardEvent); send(n, 'keyup', k, KeyboardEvent);
  },
  FOCUS(key) { focusOn(key ? find(key) ?? null : null, false); },
  // The user chose from a list, or opened a "more".
  CHOICE(key, on) {
    const n = find(key);
    if (n?._$tag === 'option') { n.selected = true; const s = n.closest('select'); send(s, 'input', { bubbles: true }); send(s, 'change', { bubbles: true }); }
    else if (n?._$tag === 'details') { n.toggleAttribute('open', on === '1'); send(n, 'toggle'); }
  },
  ANSWER(id, status, type, url, form, data) {
    const done = asked.get(+id);
    asked.delete(+id);
    done?.(status === '' ? null : { status: +status, type, url, data: form === 'b' ? bytes(0, data) : data });
  },
  SOCKET(id, what, data) {
    const s = sockets.get(+id);
    if (!s) return;
    if (what === 'open') { if (s.readyState === 0) { s.readyState = 1; s.protocol = data; send(s, 'open'); } }
    else if (what === 'close') {
      const [code, clean, reason] = split(data, 3);
      sockets.delete(+id);
      s.readyState = 3;
      if (clean !== '1') send(s, 'error');
      send(s, 'close', { code: +code, reason, wasClean: clean === '1' }, events.CloseEvent);
    } else {
      if (what === 'data') { data = bytes(0, data); data = s.binaryType === 'arraybuffer' ? data.buffer : new Blob([data]); }
      send(s, 'message', { data, origin: new URL(s.url).origin }, MessageEvent);
    }
  },
  BOXES(x, y, w, h, all, list) {
    const old = scroll;
    scroll = { x: +x, y: +y, w: +w, h: +h, all: +all };
    boxes = new Map(list ? list.split(';').map((b) => { const f = b.split(' '); return [+f[0], [+f[1], +f[2], +f[3], +f[4]]]; }) : []);
    arranging = false; boxedKey = shownKey;
    if (old.w !== scroll.w || old.h !== scroll.h) send(g, 'resize');
    lookAgain();
  },
  SCROLLED(y) { scroll.y = +y; send(document, 'scroll', { bubbles: true }); lookAgain(); },
  STEP(i) {
    if (!steps[+i]) return;
    const oldURL = here.href;
    at = +i; here = steps[at].url;
    send(g, 'popstate', { state: steps[at].state }, PopStateEvent);
    if (oldURL.split('#')[0] === here.href.split('#')[0]) send(g, 'hashchange', { oldURL, newURL: here.href }, HashChangeEvent);
  },
  TIMERS() { runTimers(); return untilNext(); },
  NEXT: untilNext,
  FLUSH: flush,
};
const names = ['', 'START', 'LOADED', 'CLICK', 'INPUT', 'ENTER', 'KEY', 'FOCUS', 'CHOICE', 'ANSWER', 'BOXES', 'SCROLLED', 'STEP', 'TIMERS', 'NEXT', 'FLUSH', 'RUN', 'MOVE', 'SOCKET', 'DRAG', 'SEEN', 'MEDIA', 'POSTED'];
/** The last part has all that is left, zero characters too. */
const split = (text, count) => { const out = []; let at = 0; for (let i; out.length < count - 1 && (i = text.indexOf('\0', at)) >= 0; at = i + 1) out.push(text.slice(at, i)); out.push(text.slice(at)); return out; };
const counts = { ANSWER: 6, SOCKET: 3, POSTED: 4 };
return (what, text) => { const name = names[what]; return name === 'START' ? tell.START(text) : tell[name]?.(...split(text, counts[name] ?? 100)); };
})
