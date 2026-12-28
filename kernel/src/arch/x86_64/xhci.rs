//! USB keyboards and mice, through the controller that PCs have had since 2012 (xHCI).
//! They can come and go at any time. Hubs and other devices are not used.
//!
//! Everything here is done by the task for devices, so nothing needs a lock.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{fence, AtomicUsize, Ordering};

use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::ps2::Event;
use new_os_hal::usb::{self, Interface, Keyboard, Kind, Mouse};

use super::pci::Device;
use super::timer;
use crate::kalloc::FRAMES;
use crate::proc;
use crate::serial::kprintln;

pub const CLASS: u32 = 0x0C_0330;
/// For `proc::wait_devices`, after those of the disk and the network.
pub const EVENT: u8 = 18;
const MAX_CONTROLLERS: usize = 4;

// Registers for the whole controller, from the end of the description on.
const COMMAND: usize = 0x00;
const STATUS: usize = 0x04;
const COMMANDS: usize = 0x18;
const CONTEXTS: usize = 0x30;
const SLOTS: usize = 0x38;
const PORT: usize = 0x400;
// For its interrupts.
const PENDING: usize = 0x20;
const TABLE_SIZE: usize = 0x28;
const TABLE: usize = 0x30;
const TAKEN: usize = 0x38;

// The state of a port.
const CONNECTED: u32 = 1 << 0;
const ENABLED: u32 = 1 << 1;
const RESET: u32 = 1 << 4;
const POWER: u32 = 1 << 9;
const CHANGES: u32 = 0b111_1111 << 17;
/// Writing back what was read must not change anything else.
const KEEP: u32 = POWER | 0b11 << 14 | 0b111 << 25;

// Kinds of entries in rings.
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS_STAGE: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE: u32 = 12;
const EVALUATE: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const SET_PLACE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;
const PORT_EVENT: u32 = 34;

const DONE: u32 = 1;
const SHORT: u32 = 13;

/// Entries in one page.
const ENTRIES: usize = PAGE_SIZE / 16;
const ANSWER_MS: u64 = 1000;
const REPEAT_AFTER_NS: u64 = 500_000_000;
const REPEAT_EVERY_NS: u64 = 35_000_000;
/// Attempts with a device that makes mistakes.
const MAX_TRIES: u8 = 3;

type Entry = [u32; 4];

unsafe fn get(at: usize) -> u32 {
    read_volatile(at as *const u32)
}

unsafe fn set(at: usize, value: u32) {
    write_volatile(at as *mut u32, value);
}

unsafe fn set_address(at: usize, value: usize) {
    set(at, value as u32);
    set(at + 4, (value as u64 >> 32) as u32);
}

unsafe fn wait(at: usize, mask: u32, value: u32, ms: u64) -> bool {
    let end = timer::now_ns() + ms * 1_000_000;
    while get(at) & mask != value {
        if timer::now_ns() > end {
            return false;
        }
        pause(1);
    }
    true
}

/// Lets other tasks run meanwhile.
fn pause(ms: u64) {
    let end = timer::now_ns() + ms * 1_000_000;
    while let Some(left) = end.checked_sub(timer::now_ns()).filter(|l| *l > 0) {
        proc::wait_devices(0, left);
    }
}

/// One page of zeros that the controller may use, given back at the end.
struct Page(usize);

impl Page {
    fn new() -> Option<Self> {
        let at = FRAMES.lock().alloc()?;
        let page = Self(at);
        if at >> 32 != 0 {
            return None; // Some controllers cannot reach it.
        }
        unsafe { write_bytes(at as *mut u8, 0, PAGE_SIZE) };
        Some(page)
    }

    fn word(&self, index: usize) -> *mut u32 {
        assert!(index < PAGE_SIZE / 4);
        (self.0 + index * 4) as *mut u32
    }

    fn put(&self, index: usize, value: u32) {
        unsafe { write_volatile(self.word(index), value) };
    }

    fn put_address(&self, index: usize, address: usize) {
        self.put(index, address as u32);
        self.put(index + 1, (address as u64 >> 32) as u32);
    }

    fn bytes(&self, len: usize) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.0 as *const u8, len.min(PAGE_SIZE)) }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        FRAMES.lock().free(self.0);
    }
}

/// Requests for the controller.
struct Ring {
    page: Page,
    next: usize,
    /// Tells new entries from old ones; changes with every round.
    round: u32,
}

impl Ring {
    fn new() -> Option<Self> {
        let page = Page::new()?;
        page.put_address((ENTRIES - 1) * 4, page.0);
        Some(Self { page, next: 0, round: 1 })
    }

    /// Returns the address of the new entry.
    fn add(&mut self, [a, b, c, d]: Entry) -> usize {
        let at = self.next * 4;
        self.page.put(at, a);
        self.page.put(at + 1, b);
        self.page.put(at + 2, c);
        fence(Ordering::SeqCst);
        self.page.put(at + 3, d & !1 | self.round);
        self.next += 1;
        if self.next == ENTRIES - 1 {
            const TURN: u32 = 1 << 1;
            fence(Ordering::SeqCst);
            self.page.put(self.next * 4 + 3, LINK << 10 | TURN | self.round);
            self.next = 0;
            self.round ^= 1;
        }
        fence(Ordering::SeqCst);
        self.page.0 + at * 4
    }
}

enum Decoder {
    Keyboard(Keyboard),
    Mouse(Mouse),
}

struct Source {
    ring: Ring,
    buffer: Page,
    /// Number in the context and for the doorbell.
    index: u32,
    packet: usize,
    decoder: Decoder,
}

struct Attached {
    port: usize,
    slot: u32,
    /// Belongs to the controller while the slot is in use.
    _context: Page,
    control: Ring,
    data: Page,
    sources: Vec<Source>,
    failed: bool,
}

struct Controller {
    registers: usize,
    doorbells: usize,
    runtime: usize,
    ports: usize,
    /// Size of one context, in words.
    context: usize,
    /// Contexts of all devices, and the pages the controller wanted for itself.
    table: Page,
    _own: Vec<Page>,
    commands: Ring,
    events: Page,
    _segments: Page,
    next: usize,
    round: u32,
    devices: Vec<Attached>,
    /// Ports to look at, a bit for each.
    changed: [u64; 4],
    /// Address of the finished entry, how it ended, the rest of the length, and the slot.
    answer: Option<(usize, u32, u32, u32)>,
    tries: [u8; 256],
}

/// Registers of the controllers, for the handler.
static BASES: [(AtomicUsize, AtomicUsize); MAX_CONTROLLERS] =
    [const { (AtomicUsize::new(0), AtomicUsize::new(0)) }; MAX_CONTROLLERS];

struct State {
    controllers: Vec<Box<Controller>>,
    events: VecDeque<Event>,
    /// The key that is held, and when it is typed again.
    held: Option<(u16, u64)>,
}

static mut STATE: State = State { controllers: Vec::new(), events: VecDeque::new(), held: None };

fn state() -> &'static mut State {
    // Only the task for devices comes here.
    unsafe { &mut *core::ptr::addr_of_mut!(STATE) }
}

/// Starts a controller. What is connected to it is found by [`poll`].
///
/// # Safety
/// `device` must be of [`CLASS`] and not in use. Only for the task for devices.
pub unsafe fn start(device: &Device) -> bool {
    let all = &mut state().controllers;
    let number = all.len();
    if number == MAX_CONTROLLERS {
        return false;
    }
    let Some(c) = Controller::start(device) else {
        kprintln!("[usb] the controller does not start");
        return false;
    };
    BASES[number].1.store(c.runtime, Ordering::Relaxed);
    BASES[number].0.store(c.registers, Ordering::Release);
    if !device.enable_messages(EVENT - 16) {
        kprintln!("[usb] the controller cannot send messages");
        return false;
    }
    const RUN: u32 = 1 << 0;
    const WITH_INTERRUPTS: u32 = 1 << 2;
    set(c.runtime + PENDING, 0b11);
    set(c.registers + COMMAND, RUN | WITH_INTERRUPTS);
    kprintln!("[usb] controller with {} ports", c.ports);
    all.push(c);
    true
}

/// Interrupt handler.
pub fn acknowledge() {
    for (registers, runtime) in &BASES {
        let base = registers.load(Ordering::Acquire);
        if base != 0 {
            unsafe {
                set(base + STATUS, 1 << 3);
                let pending = runtime.load(Ordering::Relaxed) + PENDING;
                set(pending, get(pending) | 1);
            }
        }
    }
}

/// The next event of a keyboard or mouse. Looks after new and lost devices, too. Only for
/// the task for devices.
pub fn poll() -> Option<Event> {
    let s = state();
    if s.events.is_empty() {
        for c in &mut s.controllers {
            c.serve(&mut s.events);
        }
        if let Some((code, at)) = s.held {
            if timer::now_ns() >= at {
                s.held = Some((code, timer::now_ns() + REPEAT_EVERY_NS));
                return Some(Event { event_type: 1, code, value: 1 });
            }
        }
    }
    let event = s.events.pop_front()?;
    if event.event_type == 1 && event.code < 0x100 {
        if event.value != 0 && usb::repeats(event.code) {
            s.held = Some((event.code, timer::now_ns() + REPEAT_AFTER_NS));
        } else if s.held.is_some_and(|h| h.0 == event.code) {
            s.held = None;
        }
    }
    Some(event)
}

/// How long [`poll`] will have nothing to do by itself.
pub fn quiet_ns() -> u64 {
    state().held.map_or(u64::MAX, |(_, at)| at.saturating_sub(timer::now_ns()).max(1))
}

impl Controller {
    unsafe fn start(device: &Device) -> Option<Box<Self>> {
        device.enable();
        let base = device.registers(0, 0x1_0000)?;
        let sizes = get(base + 4);
        let more = get(base + 8);
        let features = get(base + 0x10);
        let registers = base + (get(base) & 0xFF) as usize;
        let (doorbells, runtime) = (base + get(base + 0x14) as usize & !3, base + get(base + 0x18) as usize & !31);
        let (slots, ports) = (sizes & 0xFF, (sizes >> 24) as usize);
        super::mmu::map_device(base, (doorbells.max(runtime) - base) + 0x1000);

        take_from_firmware(base, (features >> 16) as usize * 4);
        connect_ports(device);

        const RESET_ALL: u32 = 1 << 1;
        const STOPPED: u32 = 1 << 0;
        const NOT_READY: u32 = 1 << 11;
        set(registers + COMMAND, 0);
        if !wait(registers + STATUS, STOPPED, STOPPED, 100) {
            return None;
        }
        set(registers + COMMAND, RESET_ALL);
        if !wait(registers + COMMAND, RESET_ALL, 0, 1000) || !wait(registers + STATUS, NOT_READY, 0, 1000) {
            return None;
        }
        if get(registers + 8) & 1 == 0 {
            return None; // It wants larger pages.
        }

        let table = Page::new()?;
        let mut own = Vec::new();
        let wanted = (more >> 21 & 31) << 5 | more >> 27;
        if wanted > 0 {
            let list = Page::new()?;
            for i in 0..(wanted as usize).min(PAGE_SIZE / 8) {
                let page = Page::new()?;
                list.put_address(i * 2, page.0);
                own.push(page);
            }
            table.put_address(0, list.0);
            own.push(list);
        }
        let commands = Ring::new()?;
        let (events, segments) = (Page::new()?, Page::new()?);
        segments.put_address(0, events.0);
        segments.put(2, ENTRIES as u32);
        set(registers + SLOTS, slots);
        set_address(registers + CONTEXTS, table.0);
        set_address(registers + COMMANDS, commands.page.0 | 1);
        set(runtime + TABLE_SIZE, 1);
        set_address(runtime + TAKEN, events.0);
        set_address(runtime + TABLE, segments.0);
        // At most 4000 interrupts in a second.
        set(runtime + PENDING + 4, 1000);
        let context = if features & 1 << 2 != 0 { 16 } else { 8 };
        Some(Box::new(Self {
            registers,
            doorbells,
            runtime,
            ports,
            context,
            table,
            _own: own,
            commands,
            events,
            _segments: segments,
            next: 0,
            round: 1,
            devices: Vec::new(),
            changed: [u64::MAX; 4],
            answer: None,
            tries: [0; 256],
        }))
    }

    /// Takes the next message of the controller.
    fn take(&mut self) -> Option<Entry> {
        let at = self.next * 4;
        let read = |i| unsafe { read_volatile(self.events.word(at + i)) };
        let last = read(3);
        if last & 1 != self.round {
            return None;
        }
        fence(Ordering::Acquire);
        let entry = [read(0), read(1), read(2), last];
        self.next += 1;
        if self.next == ENTRIES {
            self.next = 0;
            self.round ^= 1;
        }
        // Also says that the interrupt was seen.
        unsafe { set_address(self.runtime + TAKEN, self.events.0 + self.next * 16 | 1 << 3) };
        Some(entry)
    }

    fn take_all(&mut self, out: &mut VecDeque<Event>) {
        while let Some([a, _, c, d]) = self.take() {
            let (result, slot) = (c >> 24, d >> 24);
            match d >> 10 & 63 {
                PORT_EVENT => {
                    let port = (a >> 24) as usize;
                    self.changed[port / 64] |= 1 << (port % 64);
                }
                COMMAND_EVENT => self.answer = Some((a as usize, result, 0, slot)),
                TRANSFER_EVENT if d >> 16 & 31 == 1 => self.answer = Some((a as usize, result, c & 0xFF_FFFF, slot)),
                TRANSFER_EVENT => self.report(slot, d >> 16 & 31, result, c & 0xFF_FFFF, out),
                _ => {}
            }
        }
    }

    /// A keyboard or mouse has said something, or cannot any more.
    fn report(&mut self, slot: u32, index: u32, result: u32, rest: u32, out: &mut VecDeque<Event>) {
        let Some(device) = self.devices.iter_mut().find(|d| d.slot == slot) else { return };
        let Some(source) = device.sources.iter_mut().find(|s| s.index == index) else { return };
        if result != DONE && result != SHORT {
            device.failed = true;
            return;
        }
        let len = source.packet.saturating_sub(rest as usize);
        if len > 0 {
            super::random::note_time();
            source.decode(len, out);
        }
        source.ask();
        self.tries[device.port] = 0;
        unsafe { set(self.doorbells + 4 * slot as usize, index) };
    }

    /// Waits for the answer to the entry at `at`: the length that was not used, and the slot.
    fn answer_to(&mut self, at: usize, out: &mut VecDeque<Event>) -> Option<(u32, u32)> {
        let end = timer::now_ns() + ANSWER_MS * 1_000_000;
        loop {
            self.take_all(out);
            match self.answer.take() {
                Some((of, result, rest, slot)) if of == at || result != DONE && result != SHORT => {
                    return (result == DONE || result == SHORT).then_some((rest, slot));
                }
                _ => {}
            }
            if timer::now_ns() > end {
                return None;
            }
            proc::wait_devices(1 << EVENT, 5_000_000);
        }
    }

    fn command(&mut self, address: usize, kind: u32, slot: u32, out: &mut VecDeque<Event>) -> Option<u32> {
        self.answer = None;
        // The last two are about the first endpoint, which takes the questions.
        let endpoint = if matches!(kind, RESET_ENDPOINT | SET_PLACE) { 1 << 16 } else { 0 };
        let at = self.commands.add([address as u32, 0, 0, kind << 10 | endpoint | slot << 24]);
        unsafe { set(self.doorbells, 0) };
        self.answer_to(at, out).map(|(_, slot)| slot)
    }

    /// One question to a device about itself, or an order. Returns the length of the answer.
    fn ask(&mut self, d: &mut Attached, setup: [u8; 8], out: &mut VecDeque<Event>) -> Option<usize> {
        const IN: u32 = 1 << 16;
        const AT_THE_END: u32 = 1 << 5;
        const INSIDE: u32 = 1 << 6;
        self.answer = None;
        let word = |i: usize| u32::from_le_bytes([setup[i], setup[i + 1], setup[i + 2], setup[i + 3]]);
        let len = u16::from_le_bytes([setup[6], setup[7]]) as u32;
        let has_answer = len > 0;
        d.control.add([word(0), word(4), 8, SETUP << 10 | INSIDE | if has_answer { 3 << 16 } else { 0 }]);
        if has_answer {
            d.control.add([d.data.0 as u32, 0, len, DATA << 10 | IN | 1 << 2]);
        }
        let at = d.control.add([0, 0, 0, STATUS_STAGE << 10 | AT_THE_END | if has_answer { 0 } else { IN }]);
        unsafe { set(self.doorbells + 4 * d.slot as usize, 1) };
        self.answer_to(at, out).map(|_| len as usize)
    }

    /// After a device has refused a question. Otherwise it would answer none any more.
    fn go_on(&mut self, d: &mut Attached, out: &mut VecDeque<Event>) -> Option<()> {
        self.command(0, RESET_ENDPOINT, d.slot, out)?;
        let next = d.control.page.0 + d.control.next * 16 | d.control.round as usize;
        self.command(next, SET_PLACE, d.slot, out).map(drop)
    }

    fn serve(&mut self, out: &mut VecDeque<Event>) {
        loop {
            self.take_all(out);
            if let Some(i) = self.devices.iter().position(|d| d.failed) {
                let port = self.devices[i].port;
                self.detach(i, out);
                self.changed[port / 64] |= 1 << (port % 64);
            }
            let is_changed = |p: &usize| self.changed[p / 64] & 1 << (p % 64) != 0;
            // One at a time, for this can take long and keys may have been pressed.
            let Some(port) = (1..=self.ports).find(is_changed) else { return };
            self.changed[port / 64] &= !(1 << (port % 64));
            self.look_at(port, out);
        }
    }

    fn port_state(&self, port: usize) -> usize {
        self.registers + PORT + 16 * (port - 1)
    }

    fn look_at(&mut self, port: usize, out: &mut VecDeque<Event>) {
        let at = self.port_state(port);
        let now = unsafe { get(at) };
        unsafe { set(at, now & (KEEP | CHANGES)) };
        const PLUGGED: u32 = 1 << 17;
        let old = self.devices.iter().position(|d| d.port == port);
        if let Some(i) = old.filter(|_| now & CONNECTED == 0 || now & PLUGGED != 0) {
            self.detach(i, out);
        } else if old.is_some() {
            return;
        }
        if now & CONNECTED == 0 {
            self.tries[port] = 0;
            return;
        }
        if self.tries[port] >= MAX_TRIES {
            return;
        }
        self.tries[port] += 1;
        match self.attach(port, out) {
            Some(d) if !d.sources.is_empty() => {
                kprintln!("[usb] port {port}: {} keyboard(s), mouse(s) or both", d.sources.len());
                self.devices.push(d);
            }
            Some(d) => {
                kprintln!("[usb] port {port}: a device that is not used");
                self.tries[port] = MAX_TRIES;
                self.give_up(d, out);
            }
            None => {
                kprintln!("[usb] port {port}: a device that does not answer");
                self.changed[port / 64] |= 1 << (port % 64);
            }
        }
    }

    fn give_up(&mut self, d: Attached, out: &mut VecDeque<Event>) {
        if self.command(0, DISABLE_SLOT, d.slot, out).is_none() {
            // The controller may still use its memory.
            core::mem::forget(d);
            return;
        }
        self.table.put_address(d.slot as usize * 2, 0);
    }

    fn detach(&mut self, i: usize, out: &mut VecDeque<Event>) {
        let mut d = self.devices.remove(i);
        // Nothing stays pressed.
        for source in &mut d.sources {
            source.decode(0, out);
        }
        kprintln!("[usb] port {}: gone", d.port);
        self.give_up(d, out);
    }

    fn attach(&mut self, port: usize, out: &mut VecDeque<Event>) -> Option<Attached> {
        let at = self.port_state(port);
        // The plug may not be all the way in.
        pause(100);
        unsafe {
            if get(at) & ENABLED == 0 {
                set(at, get(at) & KEEP | RESET);
                if !wait(at, RESET, 0, 500) || !wait(at, ENABLED, ENABLED, 200) {
                    return None;
                }
            }
            set(at, get(at) & (KEEP | CHANGES));
        }
        pause(20);
        let speed = unsafe { get(at) } >> 10 & 15;
        let slot = self.command(0, ENABLE_SLOT, 0, out)?;
        let made = (Page::new(), Ring::new(), Page::new());
        let (Some(context), Some(control), Some(data)) = made else {
            self.command(0, DISABLE_SLOT, slot, out);
            return None;
        };
        self.table.put_address(slot as usize * 2, context.0);
        let mut d = Attached { port, slot, _context: context, control, data, sources: Vec::new(), failed: false };
        match self.set_up(&mut d, speed, out) {
            Some(()) => Some(d),
            None => {
                self.give_up(d, out);
                None
            }
        }
    }

    fn set_up(&mut self, d: &mut Attached, speed: u32, out: &mut VecDeque<Event>) -> Option<()> {
        const DESCRIBE: u8 = 6;
        const CONFIGURATION: u8 = 2;
        let size = self.context;
        let input = Page::new()?;
        // The device itself, and its first endpoint, to which questions go.
        let slot_context = |entries: u32| {
            input.put(size, entries << 27 | speed << 20);
            input.put(size + 1, (d.port as u32) << 16);
        };
        const CONTROL: u32 = 4;
        let packet = match speed {
            1 | 2 => 8,
            3 => 64,
            _ => 512,
        };
        input.put(1, 0b11);
        slot_context(1);
        input.put(2 * size + 1, packet << 16 | CONTROL << 3 | 3 << 1);
        input.put_address(2 * size + 2, d.control.page.0 | 1);
        input.put(2 * size + 4, 8);
        self.command(input.0, ADDRESS_DEVICE, d.slot, out)?;
        pause(10);
        if speed == 1 {
            // These may take more at once than what is safe to assume.
            self.ask(d, [0x80, DESCRIBE, 0, 1, 0, 0, 8, 0], out)?;
            let real = d.data.bytes(8)[7] as u32;
            if real != packet && matches!(real, 16 | 32 | 64) {
                input.put(1, 0b10);
                input.put(2 * size + 1, real << 16 | CONTROL << 3 | 3 << 1);
                self.command(input.0, EVALUATE, d.slot, out)?;
            }
        }
        self.ask(d, [0x80, DESCRIBE, 0, CONFIGURATION, 0, 0, 9, 0], out)?;
        let len = u16::from_le_bytes([d.data.bytes(4)[2], d.data.bytes(4)[3]]).clamp(9, 1024);
        let [low, high] = len.to_le_bytes();
        self.ask(d, [0x80, DESCRIBE, 0, CONFIGURATION, 0, 0, low, high], out)?;
        let (number, found) = usb::interfaces(d.data.bytes(len as usize))?;
        if found[0].is_none() {
            return Some(());
        }
        self.ask(d, [0, 9, number, 0, 0, 0, 0, 0], out)?;

        let mut last = 1;
        let mut add = 1;
        for i in found.into_iter().flatten() {
            let source = Source::new(&i)?;
            let at = (source.index as usize + 1) * size;
            const INTERRUPT_IN: u32 = 7;
            input.put(at, interval(speed, i.interval) << 16);
            input.put(at + 1, (i.packet as u32) << 16 | INTERRUPT_IN << 3 | 3 << 1);
            input.put_address(at + 2, source.ring.page.0 | 1);
            input.put(at + 4, (i.packet as u32) << 16 | i.packet as u32);
            add |= 1 << source.index;
            last = last.max(source.index);
            d.sources.push(source);
        }
        input.put(1, add);
        input.put(size, last << 27 | speed << 20);
        input.put(size + 1, (d.port as u32) << 16);
        self.command(input.0, CONFIGURE, d.slot, out)?;
        for i in found.into_iter().flatten() {
            // The simple way of reporting, and only when something changes. Some know no
            // other way, and refuse the question.
            const SIMPLE: u8 = 0x0B;
            const IDLE: u8 = 0x0A;
            for order in [SIMPLE, IDLE] {
                if self.ask(d, [0x21, order, 0, 0, i.number, 0, 0, 0], out).is_none() {
                    self.go_on(d, out)?;
                }
            }
        }
        for source in &mut d.sources {
            source.ask();
            unsafe { set(self.doorbells + 4 * d.slot as usize, source.index) };
        }
        Some(())
    }
}

impl Source {
    fn new(i: &Interface) -> Option<Self> {
        Some(Self {
            ring: Ring::new()?,
            buffer: Page::new()?,
            index: i.endpoint as u32 * 2 + 1,
            packet: (i.packet as usize).min(PAGE_SIZE),
            decoder: match i.kind {
                Kind::Keyboard => Decoder::Keyboard(Keyboard::default()),
                Kind::Mouse => Decoder::Mouse(Mouse::default()),
            },
        })
    }

    /// Lets the controller write the next report into the buffer.
    fn ask(&mut self) {
        const TELL: u32 = 1 << 5;
        const TELL_IF_SHORT: u32 = 1 << 2;
        self.ring.add([self.buffer.0 as u32, 0, self.packet as u32, NORMAL << 10 | TELL | TELL_IF_SHORT]);
    }

    fn decode(&mut self, len: usize, out: &mut VecDeque<Event>) {
        let data = self.buffer.bytes(len);
        let event = |e| {
            if out.len() < 1024 {
                out.push_back(e);
            }
        };
        match &mut self.decoder {
            Decoder::Keyboard(k) => k.report(data, event),
            Decoder::Mouse(m) => m.report(data, event),
        }
    }
}

/// How often to ask, as a power of two of 125 microseconds.
fn interval(speed: u32, wanted: u8) -> u32 {
    match speed {
        // In milliseconds.
        1 | 2 => 3 + (wanted.max(1) as u32).ilog2(),
        _ => (wanted.clamp(1, 16) - 1) as u32,
    }
}

/// The firmware may be using keyboards itself, and must stop that.
unsafe fn take_from_firmware(base: usize, first: usize) {
    const LEGACY: u32 = 1;
    const BY_FIRMWARE: u32 = 1 << 16;
    const BY_SYSTEM: u32 = 1 << 24;
    let mut at = base + first;
    for _ in 0..64 {
        if at == base || at - base >= 0x1_0000 {
            return;
        }
        let head = get(at);
        if head & 0xFF == LEGACY {
            set(at, head | BY_SYSTEM);
            wait(at, BY_FIRMWARE, 0, 1000);
            // No more messages to the firmware, and none that are still waiting.
            let keep = 0b111 << 1 | 0xFF << 5 | 0b111 << 17;
            set(at + 4, get(at + 4) & keep | 0b111 << 29);
            return;
        }
        let step = (head >> 8 & 0xFF) as usize * 4;
        if step == 0 {
            return;
        }
        at += step;
    }
}

/// Older Intel PCs have two controllers for the same ports, and start with the other one.
fn connect_ports(device: &Device) {
    const INTEL: u16 = 0x8086;
    if device.vendor == INTEL && matches!(device.id, 0x1E31 | 0x8C31 | 0x9C31 | 0x9CB1 | 0x8CB1) {
        for (which, choice) in [(0xDC, 0xD8), (0xD4, 0xD0)] {
            device.write(choice, device.read(which));
        }
    }
}
