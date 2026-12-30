//! What a program is given at its start (arguments, folder, console, files), its output,
//! and starting other programs with the same.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::Ordering;

use new_os_abi::syscall::{console, startup};

use crate::files::{self, FileError};
use crate::sync::RawLock;
use crate::thread::JoinHandle;
use crate::*;

struct Env {
    args: Vec<String>,
    folder: String,
    console: Option<Cap>,
    files: Option<Cap>,
    disk: Option<Cap>,
    ready: Option<Cap>,
    windows: Option<Cap>,
    screen: Option<Cap>,
    framebuffer: Option<Cap>,
    old_state: Vec<u8>,
    network_device: Option<Cap>,
    network: Option<Cap>,
    sound_device: Option<Cap>,
    sound: Option<Cap>,
    link: Option<Cap>,
    state: Option<Vec<u8>>,
    options: String,
    output: Option<Output>,
    inbox: Option<Cap>,
    input: Input,
    /// Where to send what is left of the input, for the program that goes on with it.
    return_to: Option<Cap>,
    /// Where a program with the same input sends what it has left.
    returned: Option<Cap>,
    /// Reads a file for a pipe.
    feeder: Option<JoinHandle<()>>,
    fonts: Option<Cap>,
    services: Option<Cap>,
    power: Option<Cap>,
    drives: Vec<(String, Cap)>,
    package: Option<Cap>,
    kept: Option<Cap>,
    system_current: Option<Cap>,
    system_other: Option<Cap>,
    system: Option<Cap>,
    updates: Option<Cap>,
    variables: Vec<(String, String)>,
}

enum Output {
    File(FileOutput),
    /// To the program on the other side.
    Pipe(Cap),
}

enum Input {
    Console,
    /// Path, how much was read, and what was read but not used yet.
    File(String, u64, Vec<u8>),
    Pipe(Cap, Vec<u8>),
}

/// The input that was used before [`redirect_input`].
pub struct OtherInput(Input, Option<Cap>, Option<JoinHandle<()>>);

/// Output going to a file, collected into larger writes.
struct FileOutput {
    path: String,
    pending: Vec<u8>,
    error: Option<FileError>,
}

struct Global(UnsafeCell<Env>);
// Changed before a program starts threads, and later only by its first one. Output has a lock.
unsafe impl Sync for Global {}
static ENV: Global = Global(UnsafeCell::new(Env {
    args: Vec::new(),
    folder: String::new(),
    console: None,
    files: None,
    disk: None,
    ready: None,
    windows: None,
    screen: None,
    framebuffer: None,
    old_state: Vec::new(),
    network_device: None,
    network: None,
    sound_device: None,
    sound: None,
    link: None,
    state: None,
    options: String::new(),
    output: None,
    inbox: None,
    input: Input::Console,
    return_to: None,
    returned: None,
    feeder: None,
    fonts: None,
    services: None,
    power: None,
    drives: Vec::new(),
    package: None,
    kept: None,
    system_current: None,
    system_other: None,
    system: None,
    updates: None,
    variables: Vec::new(),
}));

static OUTPUT: RawLock = RawLock::new();

/// Must not be held across a call that uses it again.
fn env() -> &'static mut Env {
    unsafe { &mut *ENV.0.get() }
}

/// Reads the startup messages, if there are any, and returns the argument for `main`.
#[doc(hidden)]
pub fn start(arg: u64, cap: u64, inbox: u64) -> u64 {
    env().inbox = (inbox != 0).then_some(Cap(inbox));
    if arg != startup::ARG {
        STARTUP_CAP.store(cap, Ordering::Relaxed);
        return arg;
    }
    let from = Cap(cap);
    let mut buf = [0; MAX_MESSAGE];
    while let Ok(r) = from.receive(&mut buf) {
        let e = env();
        let Some((&tag, data)) = buf[..r.len].split_first() else { continue };
        match tag {
            startup::ARGS => {
                let text = String::from_utf8_lossy(data);
                let mut parts = text.split_terminator('\0').map(String::from);
                e.folder = parts.next().unwrap_or_default();
                e.args = parts.collect();
                e.console = r.cap.or(e.console);
            }
            startup::CONSOLE => e.console = r.cap,
            startup::FILES => e.files = r.cap,
            startup::DISK => e.disk = r.cap,
            startup::READY => e.ready = r.cap,
            startup::WINDOWS => e.windows = r.cap,
            startup::SCREEN => e.screen = r.cap,
            startup::FRAMEBUFFER => e.framebuffer = r.cap,
            startup::OLD_STATE => e.old_state = data.to_vec(),
            startup::NETWORK_DEVICE => e.network_device = r.cap,
            startup::NETWORK => e.network = r.cap,
            startup::LINK => e.link = r.cap,
            startup::SOUND_DEVICE => e.sound_device = r.cap,
            startup::SOUND => e.sound = r.cap,
            startup::STATE => {
                let len = data.try_into().map_or(0, u32::from_le_bytes);
                e.state = r.cap.and_then(|memory| {
                    let state = read_shared(memory, len as usize);
                    let _ = memory.close();
                    state
                });
            }
            startup::OPTIONS => e.options = String::from_utf8_lossy(data).into_owned(),
            startup::OUTPUT => {
                let path = String::from_utf8_lossy(data).into_owned();
                e.output = Some(Output::File(FileOutput { path, pending: Vec::new(), error: None }));
            }
            startup::PIPE => e.output = r.cap.map(Output::Pipe),
            // Without a path: from the inbox.
            startup::INPUT => match (data, e.inbox) {
                ([], Some(from)) => e.input = Input::Pipe(from, Vec::new()),
                ([], None) => {}
                (path, _) => e.input = Input::File(String::from_utf8_lossy(path).into_owned(), 0, Vec::new()),
            },
            startup::INPUT_REST => {
                if let Input::Pipe(_, rest) = &mut e.input {
                    rest.extend_from_slice(data);
                }
                e.return_to = r.cap.or(e.return_to);
            }
            startup::FONTS => e.fonts = r.cap,
            startup::SERVICES => e.services = r.cap,
            startup::POWER => e.power = r.cap,
            startup::DRIVE => e.drives.extend(r.cap.map(|c| (String::from_utf8_lossy(data).into_owned(), c))),
            startup::PACKAGE => e.package = r.cap,
            startup::KEPT => e.kept = r.cap,
            startup::SYSTEM_CURRENT => e.system_current = r.cap,
            startup::SYSTEM_OTHER => e.system_other = r.cap,
            startup::SYSTEM => e.system = r.cap,
            startup::UPDATES => e.updates = r.cap,
            startup::VARIABLES => {
                let text = String::from_utf8_lossy(data);
                let all = text.split_terminator('\0').filter_map(|v| v.split_once('='));
                e.variables.extend(all.map(|(name, value)| (name.into(), value.into())));
            }
            _ => {}
        }
    }
    let _ = from.close();
    0
}

/// The program's name followed by its arguments.
pub fn args() -> &'static [String] {
    &env().args
}

pub fn folder() -> &'static str {
    match env().folder.as_str() {
        "" => "/",
        f => f,
    }
}

pub fn set_folder(path: String) {
    env().folder = path;
}

pub fn console() -> Option<Cap> {
    env().console
}

pub fn files() -> Option<Cap> {
    env().files
}

pub fn set_files(cap: Option<Cap>) {
    env().files = cap;
}

pub fn disk() -> Option<Cap> {
    env().disk
}

pub fn ready() -> Option<Cap> {
    env().ready
}

/// The window server.
pub fn windows() -> Option<Cap> {
    env().windows
}

pub fn set_windows(cap: Cap) {
    env().windows = Some(cap);
}

/// The screen device and its framebuffer.
pub fn screen() -> Option<(Cap, Cap)> {
    env().screen.zip(env().framebuffer)
}

/// The network card.
pub fn network_device() -> Option<Cap> {
    env().network_device
}

/// The network server, if this program may use the network.
pub fn network() -> Option<Cap> {
    env().network
}

pub fn set_network(cap: Option<Cap>) {
    env().network = cap;
}

/// The sound card.
pub fn sound_device() -> Option<Cap> {
    env().sound_device
}

/// The sound server.
pub fn sound() -> Option<Cap> {
    env().sound
}

pub fn set_sound(cap: Option<Cap>) {
    env().sound = cap;
}

/// The server for the link to the user's other device.
pub fn link() -> Option<Cap> {
    env().link
}

pub fn set_link(cap: Option<Cap>) {
    env().link = cap;
}

/// What this app was doing on the other device, if it is to go on with that.
pub fn take_state() -> Option<Vec<u8>> {
    env().state.take()
}

/// The value of an option given to the kernel as `name=value`.
pub fn option(name: &str) -> Option<&'static str> {
    let mut all = env().options.split_whitespace();
    all.find_map(|o| o.strip_prefix(name)?.strip_prefix('='))
}

/// Whether the kernel was given this word.
pub fn has_option(word: &str) -> bool {
    env().options.split_whitespace().any(|o| o == word)
}

/// A sector of an old desktop state disk (see `new_os_hal::legacy`).
pub fn old_state() -> &'static [u8] {
    &env().old_state
}

/// The receiving side of an endpoint, if the program was given one: servers get their
/// requests there.
pub fn inbox() -> Option<Cap> {
    env().inbox
}

/// Memory with the fonts (see `gfx::fonts`).
pub fn fonts() -> Option<Cap> {
    env().fonts
}

/// Who looks after the servers (see `services`).
pub fn services() -> Option<Cap> {
    env().services
}

/// The right to turn the computer off, which only `init` has.
pub fn power() -> Option<Cap> {
    env().power
}

/// Whole drives that VayraOS can be installed on, with their names. Only when it was started
/// from a USB stick, and only for the programs that hand them to `setup`.
pub fn drives() -> &'static [(String, Cap)] {
    &env().drives
}

/// Memory with what an installation needs (see `new_os_hal::system::package`).
pub fn package() -> Option<Cap> {
    env().package
}

/// For the filesystem server: memory from the one before it.
pub fn kept() -> Option<Cap> {
    env().kept
}

/// The `(running, other)` system partitions. Only `init` and `sysd` receive these.
pub fn system_copies() -> Option<(Cap, Cap)> {
    env().system_current.zip(env().system_other)
}

/// The system update server, held only by the serial shell and `sysupdate`.
pub fn system() -> Option<Cap> {
    env().system
}

/// The update download server, held only by `wm` and (restricted) Settings.
pub fn updates() -> Option<Cap> {
    env().updates
}

pub fn set_services(cap: Option<Cap>) {
    env().services = cap;
}

pub fn variables() -> &'static [(String, String)] {
    &env().variables
}

pub fn variable(name: &str) -> Option<&'static str> {
    variables().iter().find(|v| v.0 == name).map(|v| v.1.as_str())
}

/// Programs started from here get it, too. `None` removes it.
pub fn set_variable(name: &str, value: Option<&str>) {
    let all = &mut env().variables;
    all.retain(|v| v.0 != name);
    all.extend(value.map(|value| (name.into(), value.into())));
}

fn to_console(text: &[u8]) -> bool {
    let Some(cap) = env().console else { return false };
    let mut buf = [0; 1024];
    buf[0] = console::WRITE;
    text.chunks(buf.len() - 1).all(|part| {
        buf[1..=part.len()].copy_from_slice(part);
        // If the console is gone (its window was closed), nobody wants to see it.
        matches!(cap.send(&buf[..=part.len()]), Ok(()) | Err(SysError::Closed))
    })
}

fn to_log(mut text: &[u8]) {
    while !text.is_empty() {
        match write(text) {
            Ok(n) if n > 0 => text = &text[n..],
            _ => return,
        }
    }
}

/// Writes to the program's output: a file or another program if redirected, else the
/// console, else the log.
pub fn output(text: &[u8]) {
    OUTPUT.acquire();
    match &mut env().output {
        Some(Output::File(file)) => {
            file.pending.extend_from_slice(text);
            if file.pending.len() >= 16 * 1024 {
                // Whole blocks, which the filesystem handles best.
                file.flush(file.pending.len() / DISK_BLOCK * DISK_BLOCK);
            }
        }
        Some(Output::Pipe(to)) => {
            for part in text.chunks(DISK_BLOCK) {
                if to.send(part).is_err() {
                    // Nobody reads this any more, as in `cat large | head`.
                    return_input();
                    let _ = call(SyscallNumber::Exit, 1, 0, 0);
                }
            }
        }
        None if to_console(text) => {}
        None => to_log(text),
    }
    OUTPUT.release();
}

impl FileOutput {
    fn flush(&mut self, len: usize) {
        if self.error.is_none() {
            self.error = files::append(&self.path, &self.pending[..len]).err();
        }
        self.pending.drain(..len);
    }
}

/// Writes out collected output. `false` if some of it was lost.
pub fn finish_output() -> bool {
    let Some(Output::File(file)) = &mut env().output else { return true };
    file.flush(file.pending.len());
    match file.error {
        None => true,
        Some(e) => {
            error(&alloc::format!("{}: {}", file.path, e));
            false
        }
    }
}

/// Whether nobody reads the output any more. Not certain otherwise.
pub fn output_is_gone() -> bool {
    matches!(env().output, Some(Output::Pipe(to)) if is_gone(to))
}

/// Prints one line where the user will see it.
pub fn error(line: &str) {
    raw_error(line.as_bytes());
}

#[doc(hidden)]
pub fn raw_error(line: &[u8]) {
    if !to_console(line) || !to_console(b"\n") {
        to_log(line);
        to_log(b"\n");
    }
}

/// Whether input comes from the user, and not from a file or another program.
pub fn is_interactive() -> bool {
    matches!(env().input, Input::Console)
}

/// Reads a line of input, including its newline. `None` at the end. Ends the program if it
/// reads from a console that is gone.
pub fn read_line() -> Option<String> {
    if is_interactive() {
        return read(console::READ, "");
    }
    let mut line = Vec::new();
    while let Some(part) = read_input() {
        let end = part.iter().position(|b| *b == b'\n').map_or(part.len(), |i| i + 1);
        line.extend_from_slice(&part[..end]);
        if let Input::File(_, _, rest) | Input::Pipe(_, rest) = &mut env().input {
            *rest = part[end..].to_vec();
        }
        if line.ends_with(b"\n") {
            break;
        }
    }
    (!line.is_empty()).then(|| String::from_utf8_lossy(&line).into_owned())
}

/// The next part of the input as it is: at least one byte, or `None` at the end.
pub fn read_input() -> Option<Vec<u8>> {
    match &mut env().input {
        Input::Console => read(console::READ, "").map(String::into_bytes),
        Input::File(_, _, rest) | Input::Pipe(_, rest) if !rest.is_empty() => Some(core::mem::take(rest)),
        Input::File(path, at, _) => match files::read(path, *at) {
            Ok(part) => {
                *at += part.len() as u64;
                (!part.is_empty()).then_some(part)
            }
            Err(e) => {
                error(&alloc::format!("{path}: {e}"));
                exit(1)
            }
        },
        Input::Pipe(from, _) => {
            let mut buf = alloc::vec![0; MAX_MESSAGE];
            loop {
                let r = from.receive(&mut buf).ok()?;
                if r.len > 0 {
                    buf.truncate(r.len);
                    return Some(buf);
                }
            }
        }
    }
}

/// Gives back the end of what was read, to be read again.
pub fn unread_input(mut part: Vec<u8>) {
    if let Input::File(_, _, rest) | Input::Pipe(_, rest) = &mut env().input {
        part.append(rest);
        *rest = part;
    }
}

/// Reads from this file until [`restore_input`].
pub fn redirect_input(path: String) -> OtherInput {
    let e = env();
    let input = core::mem::replace(&mut e.input, Input::File(path, 0, Vec::new()));
    OtherInput(input, e.return_to.take(), e.feeder.take())
}

pub fn restore_input(other: OtherInput) {
    let e = env();
    e.return_to = other.1;
    let ended = core::mem::replace(&mut e.input, other.0);
    let feeder = core::mem::replace(&mut e.feeder, other.2);
    if let (Input::Pipe(from, _), Some(feeder)) = (ended, feeder) {
        let _ = from.close();
        // Unless a program is left that reads this, it notices.
        for _ in 0..100 {
            if feeder.is_finished() {
                return;
            }
            sleep_ms(1);
        }
        core::mem::forget(feeder);
    }
}

/// The input for a program that is to go on where this one is, as a pipe. `None`: the console,
/// or it does not work.
fn shared_input() -> Option<Cap> {
    if let Input::File(path, at, rest) = &mut env().input {
        let (path, mut at) = (path.clone(), *at);
        let (to, from) = pipe().ok()?;
        let feeder = crate::thread::spawn(move || {
            while let Ok(part) = files::read(&path, at).inspect_err(|e| error(&alloc::format!("{path}: {e}"))) {
                if part.is_empty() || to.send(&part).is_err() {
                    break;
                }
                at += part.len() as u64;
            }
            let _ = to.close();
        });
        if let Err(e) = feeder {
            error(&alloc::format!("cannot start a thread: {e:?}"));
            let _ = (to.close(), from.close());
            return None;
        }
        let rest = core::mem::take(rest);
        env().feeder = feeder.ok();
        env().input = Input::Pipe(from, rest);
    }
    match env().input {
        Input::Pipe(from, _) => Some(from),
        _ => None,
    }
}

/// Once a program with this program's input has ended: takes back what it has read but not used.
pub fn take_back_input() {
    let Some(from) = env().returned.take() else { return };
    let mut buf = alloc::vec![0; MAX_MESSAGE];
    let mut left = Vec::new();
    while let Ok((r, _)) = receive_any(from, from, &mut buf, Wait::Never) {
        left.extend_from_slice(&buf[..r.len]);
    }
    let _ = from.close();
    if let Input::Pipe(_, rest) = &mut env().input {
        *rest = left;
    }
}

/// For whoever goes on with the input: what was read but not used.
pub(crate) fn return_input() {
    let e = env();
    if let (Some(to), Input::Pipe(_, rest)) = (e.return_to.take(), &e.input) {
        let _ = rest.chunks(DISK_BLOCK).try_for_each(|part| to.try_send(part));
        let _ = to.close();
    }
}

/// Both ends of a new pipe: to write and to read.
pub fn pipe() -> Result<(Cap, Cap), SysError> {
    let both = endpoint()?;
    let ends = both.restrict(Rights::WRITE).and_then(|to| Ok((to, both.restrict(Rights::READ)?)));
    let _ = both.close();
    ends
}

/// How the shell reads a command: the user can move in the line and ask for completions.
pub enum Edited {
    Line(String),
    /// The text before and after the cursor, where the user has pressed Tab. The line stays
    /// open: go on with [`edit_line`].
    Tab(String, String),
    End,
}

/// What to do with the line that is being edited.
pub enum Edit<'a> {
    New,
    /// Go on after [`Edited::Tab`] with this inserted at the cursor.
    Insert(&'a str),
    /// The same, on a new line of the screen.
    Redraw,
}

pub fn edit_line(how: Edit) -> Edited {
    let Some(cap) = env().console else { return Edited::End };
    let (kind, text) = match how {
        Edit::New => (console::EDIT_NEW, ""),
        Edit::Insert(text) => (console::EDIT_INSERT, text),
        Edit::Redraw => (console::EDIT_REDRAW, ""),
    };
    let mut buf = alloc::vec![0; MAX_MESSAGE];
    let n = match request(cap, &[&[console::EDIT, kind], text.as_bytes()].concat(), &mut buf) {
        Err(SysError::Closed) => exit(1),
        Err(_) => return Edited::End,
        Ok(n) => n,
    };
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    match buf[..n].iter().position(|b| *b == b'\t') {
        _ if n == 0 => Edited::End,
        Some(tab) => Edited::Tab(text(&buf[..tab]), text(&buf[tab + 1..n])),
        None => Edited::Line(text(&buf[..n])),
    }
}

/// Like [`read_line`], for passwords: what is typed is not shown, from the moment the user
/// sees `prompt`.
pub fn read_secret(prompt: &str) -> Option<String> {
    read(console::READ_SECRET, prompt)
}

fn read(how: u8, prompt: &str) -> Option<String> {
    let cap = env().console?;
    let mut buf = [0; 1024];
    let n = match request(cap, &[&[how], prompt.as_bytes()].concat(), &mut buf) {
        Err(SysError::Closed) => exit(1),
        result => result.ok()?,
    };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// Sends `data` with a fresh reply endpoint and waits for the answer. Fails with
/// `Closed` if the receiver goes away without answering.
pub fn request(to: Cap, data: &[u8], answer: &mut [u8]) -> Result<usize, SysError> {
    let r = request_cap(to, data, answer)?;
    r.cap.map_or(Ok(()), Cap::close)?;
    Ok(r.len)
}

/// Like [`request`], for answers that carry a capability.
pub fn request_cap(to: Cap, data: &[u8], answer: &mut [u8]) -> Result<Received, SysError> {
    request_within(to, data, answer, 0)
}

/// The same, but fails with `TimedOut` if there is no answer after so long (0: never).
pub fn request_within(to: Cap, data: &[u8], answer: &mut [u8], timeout_ms: u64) -> Result<Received, SysError> {
    let both = endpoint()?;
    let sides = both.restrict(Rights::READ).and_then(|receive| {
        both.restrict(Rights::WRITE).map(|send| (receive, send)).inspect_err(|_| {
            let _ = receive.close();
        })
    });
    let _ = both.close();
    let (receive, send) = sides?;
    let end = time_ms() + timeout_ms;
    let sent = loop {
        // Waiting for room in the queue counts, too.
        match if timeout_ms == 0 { to.send_with(data, send) } else { to.try_send_with(data, send) } {
            Err(SysError::WouldBlock) if time_ms() < end => sleep_ms(2),
            Err(SysError::WouldBlock) => break Err(SysError::TimedOut),
            result => break result,
        }
    };
    // From here on only the receiver can answer.
    let _ = send.close();
    let result = sent.and_then(|_| receive.receive_within(answer, timeout_ms));
    let _ = receive.close();
    result
}

/// Whether the server behind this was given up, so that nobody can use it any more. A server
/// that is just being started again does not count.
pub fn is_gone(server: Cap) -> bool {
    server.try_send(&[]) == Err(SysError::Closed)
}

/// Starts a program with this program's folder, console, windows and options.
pub struct Command<'a> {
    pub name: &'a str,
    pub args: &'a [String],
    pub output: Option<&'a str>,
    /// Instead of a file: the sending side of a pipe.
    pub output_pipe: Option<Cap>,
    /// Read input from this file.
    pub input: Option<&'a str>,
    /// The receiving side of a pipe to read input from.
    pub input_pipe: Option<Cap>,
    /// Without one of the above: this program's own input, where it is now. Once the program has
    /// ended, call [`take_back_input`].
    pub same_input: bool,
    /// Without a file or a pipe: this program's own output.
    pub same_output: bool,
    /// For servers: see [`inbox`].
    pub inbox: Option<Cap>,
    pub services: Option<Cap>,
    /// Instead of this program's own console.
    pub console: Option<Cap>,
    pub disk: Option<Cap>,
    /// For the filesystem server: see [`kept`].
    pub kept: Option<Cap>,
    pub ready: Option<Cap>,
    /// The screen and its framebuffer.
    pub screen: Option<(Cap, Cap)>,
    pub network_device: Option<Cap>,
    /// What the program may reach; this program's own files and network unless changed.
    pub files: Option<Cap>,
    pub network: Option<Cap>,
    pub sound_device: Option<Cap>,
    pub sound: Option<Cap>,
    pub link: Option<Cap>,
    pub windows: Option<Cap>,
    /// Shared memory and its length, for [`take_state`].
    pub state: Option<(Cap, u32)>,
    /// With this program's drives and package.
    pub installs: bool,
    /// The `(running, other)` system partitions, passed only by `init` to `sysd`.
    pub system_copies: Option<(Cap, Cap)>,
    /// The system update server, never inherited unless explicitly set.
    pub system: Option<Cap>,
    /// The update download server, never inherited unless explicitly set.
    pub updates: Option<Cap>,
}

impl<'a> Command<'a> {
    pub fn new(name: &'a str, args: &'a [String]) -> Self {
        Self {
            name,
            args,
            output: None,
            output_pipe: None,
            input: None,
            input_pipe: None,
            same_input: false,
            same_output: false,
            inbox: None,
            services: None,
            console: None,
            disk: None,
            kept: None,
            ready: None,
            screen: None,
            network_device: None,
            files: files(),
            network: network(),
            sound_device: None,
            sound: sound(),
            link: link(),
            windows: windows(),
            state: None,
            installs: false,
            system_copies: None,
            system: None,
            updates: None,
        }
    }

    /// Returns the pid.
    pub fn start(&self) -> Result<u64, SysError> {
        let shared = (self.same_input && self.input.is_none() && self.input_pipe.is_none()).then(shared_input).flatten();
        let input_pipe = self.input_pipe.or(shared);
        let (mut output, mut output_pipe) = (self.output, self.output_pipe);
        if self.same_output && output.is_none() && output_pipe.is_none() {
            finish_output(); // This comes before what the program writes.
            match &env().output {
                Some(Output::File(file)) => output = Some(&file.path),
                Some(Output::Pipe(to)) => output_pipe = Some(*to),
                None => {}
            }
        }
        let mut text = Vec::from([startup::ARGS]);
        let parts = [folder(), self.name];
        for part in parts.into_iter().chain(self.args.iter().map(String::as_str)) {
            text.extend_from_slice(part.as_bytes());
            text.push(0);
        }

        let both = endpoint()?;
        let sides = both.restrict(Rights::READ).and_then(|theirs| {
            let ours = both.restrict(Rights::WRITE);
            let inbox = input_pipe.or(self.inbox);
            let pid = ours.and_then(|_| spawn_with_both(self.name, startup::ARG, theirs, inbox));
            let _ = theirs.close();
            ours.and_then(|to| pid.map(|pid| (to, pid)).inspect_err(|_| {
                let _ = to.close();
            }))
        });
        // From here on only the program can receive, so its end is noticed.
        let _ = both.close();
        let (to, pid) = sides?;
        let send = || {
            let caps = [
                (startup::FILES, self.files),
                (startup::DISK, self.disk),
                (startup::READY, self.ready),
                (startup::KEPT, self.kept),
                (startup::SYSTEM_CURRENT, self.system_copies.map(|c| c.0)),
                (startup::SYSTEM_OTHER, self.system_copies.map(|c| c.1)),
                (startup::SYSTEM, self.system),
                (startup::UPDATES, self.updates),
                (startup::WINDOWS, self.windows),
                (startup::NETWORK, self.network),
                (startup::LINK, self.link),
                (startup::NETWORK_DEVICE, self.network_device),
                (startup::SOUND_DEVICE, self.sound_device),
                (startup::SOUND, self.sound),
                (startup::SCREEN, self.screen.map(|s| s.0)),
                (startup::FRAMEBUFFER, self.screen.map(|s| s.1)),
                (startup::FONTS, fonts()),
                (startup::SERVICES, self.services),
                (startup::PIPE, output_pipe),
            ];
            for (tag, cap) in caps {
                if let Some(cap) = cap {
                    to.send_with(&[tag], cap)?;
                }
            }
            for (name, drive) in drives().iter().filter(|_| self.installs) {
                to.send_with(&[&[startup::DRIVE], name.as_bytes()].concat(), *drive)?;
            }
            if let Some(memory) = package().filter(|_| self.installs) {
                to.send_with(&[startup::PACKAGE], memory)?;
            }
            if let Some((memory, len)) = self.state {
                to.send_with(&[&[startup::STATE], &len.to_le_bytes()[..]].concat(), memory)?;
            }
            to.send_with(&text, self.console.or(console()).unwrap_or(Cap(0)))?;
            if !env().options.is_empty() {
                to.send(&[&[startup::OPTIONS], env().options.as_bytes()].concat())?;
            }
            for (name, value) in variables() {
                to.send(&[&[startup::VARIABLES], name.as_bytes(), b"=", value.as_bytes(), &[0]].concat())?;
            }
            if let Some(path) = output {
                to.send(&[&[startup::OUTPUT], path.as_bytes()].concat())?;
            }
            if self.input.is_some() || input_pipe.is_some() {
                to.send(&[&[startup::INPUT], self.input.unwrap_or("").as_bytes()].concat())?;
            }
            if let (Some(_), Input::Pipe(_, rest)) = (shared, &env().input) {
                let (theirs, ours) = pipe()?;
                let sent = to.send_with(&[startup::INPUT_REST], theirs);
                let _ = theirs.close();
                let old = env().returned.replace(ours);
                old.map(Cap::close);
                sent?;
                for part in rest.chunks(DISK_BLOCK) {
                    to.send(&[&[startup::INPUT_REST], part].concat())?;
                }
            }
            Ok(())
        };
        let sent = send();
        let _ = to.close();
        match sent {
            // It has ended already; that is told like any other end.
            Ok(()) | Err(SysError::Closed) => Ok(pid),
            Err(e) => {
                let _ = kill(pid);
                let _ = wait(pid);
                Err(e)
            }
        }
    }
}

/// Tells the console which children Ctrl-C should end.
pub fn set_foreground(pids: &[u64]) {
    if let Some(cap) = env().console {
        let mut message = Vec::from([console::FOREGROUND]);
        pids.iter().for_each(|pid| message.extend_from_slice(&(*pid as u32).to_le_bytes()));
        let _ = cap.send(&message);
    }
}

/// Is told when the user presses Ctrl-C while there is no child to end.
pub struct Interrupt(Cap);

impl Interrupt {
    pub fn watch() -> Option<Self> {
        let both = endpoint().ok()?;
        let (receive, send) = (both.restrict(Rights::READ), both.restrict(Rights::WRITE));
        let _ = both.close();
        let (receive, send) = (receive.ok()?, send.ok()?);
        let sent = console().is_some_and(|c| c.send_with(&[console::INTERRUPT], send).is_ok());
        let _ = send.close();
        let this = Self(receive);
        sent.then_some(this)
    }

    pub fn happened(&self) -> bool {
        receive_any(self.0, self.0, &mut [0; 8], Wait::Never).is_ok()
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}
