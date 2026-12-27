//! What a program is given at its start (arguments, folder, console, files), its output,
//! and starting other programs with the same.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::Ordering;

use new_os_abi::syscall::{console, startup};

use crate::files::{self, FileError};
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
    output: Option<FileOutput>,
}

/// Output going to a file, collected into larger writes.
struct FileOutput {
    path: String,
    offset: u64,
    pending: Vec<u8>,
    error: Option<FileError>,
}

struct Global(UnsafeCell<Env>);
// Programs have one thread.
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
}));

/// Must not be held across a call that uses it again.
fn env() -> &'static mut Env {
    unsafe { &mut *ENV.0.get() }
}

/// Reads the startup messages, if there are any, and returns the argument for `main`.
#[doc(hidden)]
pub fn start(arg: u64, cap: u64) -> u64 {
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
                let offset = files::stat(&path).map_or(0, |s| s.size);
                e.output = Some(FileOutput {
                    path,
                    offset,
                    pending: Vec::new(),
                    error: None,
                });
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

/// A sector of an old desktop state disk (see `new_os_hal::legacy`).
pub fn old_state() -> &'static [u8] {
    &env().old_state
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

/// Writes to the program's output: a file if redirected, else the console, else the log.
pub fn output(text: &[u8]) {
    match &mut env().output {
        Some(file) => {
            file.pending.extend_from_slice(text);
            if file.pending.len() >= 16 * 1024 {
                file.flush();
            }
        }
        None if to_console(text) => {}
        None => to_log(text),
    }
}

impl FileOutput {
    fn flush(&mut self) {
        if self.error.is_none() {
            self.error = files::write(&self.path, self.offset, &self.pending).err();
            self.offset += self.pending.len() as u64;
        }
        self.pending.clear();
    }
}

/// Writes out collected output. `false` if some of it was lost.
pub fn finish_output() -> bool {
    let Some(file) = &mut env().output else { return true };
    file.flush();
    match file.error {
        None => true,
        Some(e) => {
            error(&alloc::format!("{}: {}", file.path, e));
            false
        }
    }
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

/// Reads a line from the console, including its newline. `None` at the end of input.
/// Ends the program if the console is gone.
pub fn read_line() -> Option<String> {
    read(console::READ)
}

/// Like [`read_line`], for passwords: what is typed is not shown.
pub fn read_secret() -> Option<String> {
    read(console::READ_SECRET)
}

fn read(how: u8) -> Option<String> {
    let cap = env().console?;
    let mut buf = [0; 1024];
    let n = match request(cap, &[how], &mut buf) {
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
    let both = endpoint()?;
    let sides = both.restrict(Rights::READ).and_then(|receive| {
        both.restrict(Rights::WRITE).map(|send| (receive, send)).inspect_err(|_| {
            let _ = receive.close();
        })
    });
    let _ = both.close();
    let (receive, send) = sides?;
    let sent = to.send_with(data, send);
    // From here on only the receiver can answer.
    let _ = send.close();
    let result = sent.and_then(|_| receive.receive(answer));
    let _ = receive.close();
    result
}

/// Starts a program with this program's folder, console, windows and options.
pub struct Command<'a> {
    pub name: &'a str,
    pub args: &'a [String],
    pub output: Option<&'a str>,
    /// Instead of this program's own console.
    pub console: Option<Cap>,
    pub disk: Option<Cap>,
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
}

impl<'a> Command<'a> {
    pub fn new(name: &'a str, args: &'a [String]) -> Self {
        Self {
            name,
            args,
            output: None,
            console: None,
            disk: None,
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
        }
    }

    /// Returns the pid.
    pub fn start(&self) -> Result<u64, SysError> {
        let mut text = Vec::from([startup::ARGS]);
        let parts = [folder(), self.name];
        for part in parts.into_iter().chain(self.args.iter().map(String::as_str)) {
            text.extend_from_slice(part.as_bytes());
            text.push(0);
        }
        let mut output = Vec::from([startup::OUTPUT]);
        output.extend_from_slice(self.output.unwrap_or("").as_bytes());

        let to = endpoint()?;
        let start = || {
            let caps = [
                (startup::FILES, self.files),
                (startup::DISK, self.disk),
                (startup::READY, self.ready),
                (startup::WINDOWS, self.windows),
                (startup::NETWORK, self.network),
                (startup::LINK, self.link),
                (startup::NETWORK_DEVICE, self.network_device),
                (startup::SOUND_DEVICE, self.sound_device),
                (startup::SOUND, self.sound),
                (startup::SCREEN, self.screen.map(|s| s.0)),
                (startup::FRAMEBUFFER, self.screen.map(|s| s.1)),
            ];
            for (tag, cap) in caps {
                if let Some(cap) = cap {
                    to.send_with(&[tag], cap)?;
                }
            }
            if let Some((memory, len)) = self.state {
                to.send_with(&[&[startup::STATE], &len.to_le_bytes()[..]].concat(), memory)?;
            }
            to.send_with(&text, self.console.or(console()).unwrap_or(Cap(0)))?;
            // No more than 8 messages in all: nobody receives them yet.
            if !env().options.is_empty() {
                to.send(&[&[startup::OPTIONS], env().options.as_bytes()].concat())?;
            }
            if self.output.is_some() {
                to.send(&output)?;
            }
            let theirs = to.restrict(Rights::READ)?;
            let pid = spawn_with(self.name, startup::ARG, theirs);
            theirs.close()?;
            pid
        };
        let pid = start();
        to.close()?;
        pid
    }
}

/// Tells the console which child Ctrl-C should end.
pub fn set_foreground(pid: u64) {
    if let Some(cap) = env().console {
        let mut message = [console::FOREGROUND, 0, 0, 0, 0];
        message[1..].copy_from_slice(&(pid as u32).to_le_bytes());
        let _ = cap.send(&message);
    }
}
