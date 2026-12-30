//! The first program: starts the filesystem server, prepares a new disk, then keeps the
//! other servers, a shell on the serial port and the desktop running.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::access::PRIVATE;
use new_os_hal::{journal, legacy};
use vayra_user::env::Command;
use vayra_user::services::request;
use vayra_user::splash::Splash;
use vayra_user::system as sys;
use vayra_user::trees::{self, say, Outcome};
use vayra_user::*;

entry!(main);

/// Labels of messages to `ends`: from the servers by their place in the list, counted from
/// 1, and from the shell that may restart them.
const ADMIN: u32 = 100;
/// From the desktop, which may only turn the computer off.
const DESKTOP: u32 = 101;
/// A server that ran for less than this had a quick end.
const QUICK_MS: u64 = 20_000;
/// Quick ends in a row until it is left alone.
const MAX_QUICK: u32 = 5;
const FIRST_DELAY_MS: u64 = 100;
/// How often to try again when a server is too busy for what was kept for it.
const RETRY_MS: u64 = 20;
/// How often the boot splash moves.
const SPLASH_MS: u64 = 16;

const FSD: usize = 0;
const NETD: usize = 1;
const SOUNDD: usize = 2;
const LINKD: usize = 3;
const SYSD: usize = 4;
const UPDATED: usize = 5;
/// How long the desktop must stay up before the running system copy is marked working.
const DESKTOP_OK_MS: u64 = 30_000;
/// How long saving may take before the computer is turned off all the same.
const SAVE_MS: u64 = 20_000;

/// Programs that have to run all the time.
const PROGRAMS: [&str; 2] = ["sh", "wm"];

/// A server that is started again when it ends. Its clients do not notice more than that
/// what they were doing fails, because the endpoint stays the same.
struct Service {
    name: &'static str,
    label: u32,
    /// Both ends of where it takes requests. `None` once it was given up.
    clients: Option<Cap>,
    /// What it needs, which only it gets.
    device: Option<Cap>,
    files: Option<Cap>,
    network: Option<Cap>,
    pid: Option<u64>,
    started_at: u64,
    /// Whether it has ever said that it works.
    worked: bool,
    quick: u32,
    restarts: u32,
    /// When to start it again.
    start_at: Option<u64>,
    /// Messages to repeat to a new one, by their first byte.
    kept: Vec<(Vec<u8>, Option<Cap>)>,
    /// How many of them the current one still has to get.
    missing: usize,
}

struct Init {
    /// Servers and children report here.
    ends: Cap,
    services: Vec<Service>,
    pids: [Option<u64>; PROGRAMS.len()],
    start_at: [u64; PROGRAMS.len()],
    sound: Option<Cap>,
    admin: Cap,
    desktop: Cap,
    /// What the filesystem server leaves for the next one.
    kept: Option<Cap>,
    /// Until the desktop is started.
    splash: Option<Splash>,
    /// Labeled channels to `sysd` (present only when system copy partitions exist).
    sysd_init: Option<Cap>,
    sysd_admin: Option<Cap>,
    /// Channel to `updated`, passed only to `wm`.
    updated: Option<Cap>,
    /// When `wm` was last started, and whether it already stayed healthy long enough.
    wm_started_at: Option<u64>,
    desktop_ok: bool,
    desktop_ok_sent: bool,
}

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("init: {e:?}");
            1
        }
    }
}

fn run() -> Result<u32, SysError> {
    let splash = Splash::show();
    let ends = endpoint()?;
    watch_children(ends)?;
    let mut init = Init {
        ends,
        services: Vec::new(),
        pids: [None; PROGRAMS.len()],
        start_at: [0; PROGRAMS.len()],
        sound: None,
        admin: ends.label(ADMIN)?,
        desktop: ends.label(DESKTOP)?,
        kept: shared_memory(journal::BYTES).ok(),
        splash,
        sysd_init: None,
        sysd_admin: None,
        updated: None,
        wm_started_at: None,
        desktop_ok: false,
        desktop_ok_sent: false,
    };
    init.progress(15);
    // Each server gets only what it is given here, not what other programs may use.
    env::set_files(init.start_files());
    init.progress(50);
    let network = init.add("netd", env::network_device(), None, None);
    env::set_network(init.only(NETD, net::OUTGOING));
    init.sound = init.add("soundd", env::sound_device(), None, None);
    env::set_sound(init.only(SOUNDD, sound::PLAYER));
    init.progress(65);
    // Not if it is locked: then it was in use before.
    let settings = files::stat("/System/settings");
    if settings.err() == Some(files::FileError::Fs(files::FsError::NotFound)) {
        if let Err(e) = prepare_disk() {
            eprintln!("init: cannot prepare the disk: {e}");
        }
    }
    let grant = |path: &str| files::Grant { path: path.into(), write: true };
    let files = files::lasting_grant(&[grant(PRIVATE), grant("/Documents")]).ok();
    env::set_link(init.add("linkd", None, files, network));
    if let Some((current, _)) = env::system_copies() {
        if let Some(unused) = init.add("sysd", Some(current), None, None) {
            let _ = unused.close();
        }
        init.sysd_init = init.only(SYSD, sys::role::INIT);
        init.sysd_admin = init.only(SYSD, sys::role::ADMIN);
        init.updated = init.add("updated", None, None, env::network());
    }
    init.keep_running()
}

impl Init {
    fn progress(&mut self, percent: i32) {
        if let Some(splash) = &mut self.splash {
            splash.progress(percent);
        }
    }

    /// Runs the filesystem server and returns where it takes requests, once it can.
    fn start_files(&mut self) -> Option<Cap> {
        let disk = env::disk();
        if disk.is_none() {
            eprintln!("No disk for files: nothing you save will be kept.");
        }
        let files = self.add("fsd", disk, None, None);
        let mut buf = alloc::vec![0; MAX_MESSAGE];
        while self.services[FSD].clients.is_some() && !self.services[FSD].worked {
            let r = self.ends.receive(&mut buf).ok()?;
            self.message(&buf[..r.len], r);
        }
        files.filter(|_| self.services[FSD].worked)
    }

    /// Starts a server and returns where it takes all kinds of requests. For all but `linkd` there is
    /// none without a device.
    fn add(
        &mut self,
        name: &'static str,
        device: Option<Cap>,
        files: Option<Cap>,
        network: Option<Cap>,
    ) -> Option<Cap> {
        let has_device = matches!(name, "linkd" | "updated") || device.is_some();
        let clients = has_device.then(|| endpoint().ok()).flatten();
        self.services.push(Service {
            name,
            label: self.services.len() as u32 + 1,
            clients,
            device,
            files,
            network,
            pid: None,
            started_at: 0,
            worked: false,
            quick: 0,
            restarts: 0,
            start_at: None,
            kept: Vec::new(),
            missing: 0,
        });
        let all = clients?.restrict(Rights::WRITE).ok();
        let _ = self.start_service(self.services.len() - 1);
        all
    }

    /// For ordinary programs: may do only what the server allows for this label.
    fn only(&self, i: usize, label: u32) -> Option<Cap> {
        self.services.get(i)?.clients?.label(label).ok()
    }

    fn start_service(&mut self, i: usize) -> Result<(), SysError> {
        let s = &mut self.services[i];
        let Some(clients) = s.clients else { return Ok(()) };
        let ready = self.ends.label(s.label)?;
        let command = Command {
            inbox: Some(clients),
            ready: Some(ready),
            disk: s.device.filter(|_| i == FSD),
            kept: self.kept.filter(|_| i == FSD),
            network_device: s.device.filter(|_| i == NETD),
            sound_device: s.device.filter(|_| i == SOUNDD),
            system_copies: env::system_copies().filter(|_| i == SYSD),
            system: self.sysd_admin.filter(|_| i == UPDATED),
            files: s.files,
            network: s.network,
            sound: None,
            link: None,
            ..Command::new(s.name, &[])
        };
        // Those that give out labels have to know how many there were before them.
        let before = [alloc::format!("{}", s.restarts)];
        let started = Command { args: if matches!(i, FSD | NETD) { &before } else { &[] }, ..command }.start();
        let _ = ready.close();
        s.started_at = time_ms();
        s.start_at = None;
        match started {
            Ok(pid) => {
                s.pid = Some(pid);
                s.missing = s.kept.len();
            }
            Err(e) => {
                eprintln!("init: cannot start {}: {e:?}", s.name);
                self.plan_restart(i);
            }
        }
        started.map(drop)
    }

    /// After a server has ended, or could not start.
    fn plan_restart(&mut self, i: usize) {
        let s = &mut self.services[i];
        let now = time_ms();
        s.quick = if now - s.started_at < QUICK_MS { s.quick + 1 } else { 1 };
        if s.quick > MAX_QUICK || !s.worked {
            // From here on, whoever asks it gets an error and does not wait.
            if let Some(clients) = s.clients.take() {
                eprintln!("init: {} does not work and is left alone", s.name);
                let _ = clients.close();
            }
            return;
        }
        s.start_at = Some(now + (FIRST_DELAY_MS << (s.quick - 1)));
    }

    fn service_ended(&mut self, i: usize, status: u64) {
        let s = &mut self.services[i];
        s.pid = None;
        s.restarts += 1;
        match fault_class(status) {
            Some(class) => eprintln!("init: {} crashed (fault class {class:#x})", s.name),
            None => eprintln!("init: {} has stopped", s.name),
        }
        self.plan_restart(i);
        // It does not notice by itself that its connections are gone.
        if let (NETD, Some(pid)) = (i, self.services.get(LINKD).and_then(|s| s.pid)) {
            let _ = kill(pid);
        }
    }

    /// Hands the messages that were kept to a server that was started again.
    fn send_kept(&mut self) {
        for s in &mut self.services {
            let Some(clients) = s.clients else { continue };
            while s.missing > 0 {
                let (message, cap) = &s.kept[s.kept.len() - s.missing];
                match clients.try_send_with(message, cap.unwrap_or(Cap(0))) {
                    Err(SysError::WouldBlock) => break,
                    _ => s.missing -= 1,
                }
            }
        }
    }

    fn keep(&mut self, i: usize, message: &[u8], cap: Option<Cap>) {
        let s = &mut self.services[i];
        // Nothing is missing any more: the order may change.
        if let Some(old) = s.kept.iter().position(|(m, _)| m.first() == message.first()) {
            let at_end = s.kept.len() - old <= s.missing;
            s.missing -= at_end as usize;
            if let Some(cap) = s.kept.remove(old).1 {
                let _ = cap.close();
            }
        }
        // Before those that are still missing: this one it has already.
        s.kept.insert(s.kept.len() - s.missing, (message.into(), cap));
    }

    fn list(&self) -> String {
        let mut text = String::new();
        for s in &self.services {
            let state = match (s.pid, s.clients) {
                (Some(_), _) => "running",
                (_, Some(_)) => "starting",
                (_, None) => "not available",
            };
            text += &alloc::format!("{:<8} {state}, started again {} times\n", s.name, s.restarts);
        }
        text
    }

    fn restart(&mut self, name: &[u8]) -> &'static str {
        if name == b"desktop" {
            let pid = PROGRAMS.iter().position(|p| *p == "wm").and_then(|i| self.pids[i]);
            return pid.map_or("not running", |pid| kill(pid).map_or("cannot be ended", |_| ""));
        }
        let Some(i) = self.services.iter().position(|s| s.name.as_bytes() == name) else {
            return "no such service";
        };
        let s = &mut self.services[i];
        match s.pid {
            Some(pid) => kill(pid).map_or("cannot be ended", |_| ""),
            None if s.clients.is_none() => "not available",
            None => "",
        }
    }

    fn message(&mut self, m: &[u8], r: Received) {
        if let Some((ended, status)) = ended_child(r.sender, m) {
            if let Some(i) = self.pids.iter().position(|p| *p == Some(ended)) {
                self.pids[i] = None;
                self.start_at[i] = time_ms() + 500; // Do not spin if it keeps failing.
                if PROGRAMS[i] == "wm" {
                    self.wm_started_at = None;
                }
            } else if let Some(i) = self.services.iter().position(|s| s.pid == Some(ended)) {
                self.service_ended(i, status);
            }
            return;
        }
        let service = (r.label as usize).checked_sub(1).filter(|i| *i < self.services.len());
        match (service, m.split_first()) {
            (Some(i), None) => {
                self.services[i].worked = true;
                if i == SYSD {
                    self.desktop_ok_sent = false;
                }
            }
            (Some(i), Some((&request::KEEP, message))) if !message.is_empty() => {
                return self.keep(i, message, r.cap);
            }
            (None, Some((&request::POWER, data))) if matches!(r.label, ADMIN | DESKTOP) => {
                // Its last changes are written when it starts again.
                if self.services[FSD].start_at.is_some() {
                    let _ = self.start_service(FSD);
                }
                let answer = power_off(data == [1], self.services[FSD].clients.is_some());
                if let Some(to) = r.cap {
                    let _ = to.try_send(answer.as_bytes());
                }
            }
            (None, Some((&op, data))) if r.label == ADMIN => {
                let list;
                let answer = match op {
                    request::LIST => {
                        list = self.list();
                        &list
                    }
                    request::RESTART => self.restart(data),
                    _ => "what?",
                };
                if let Some(to) = r.cap {
                    let _ = to.try_send(answer.as_bytes());
                }
            }
            _ => {}
        }
        if let Some(cap) = r.cap {
            let _ = cap.close();
        }
    }

    fn keep_running(&mut self) -> Result<u32, SysError> {
        let mut buf = alloc::vec![0; MAX_MESSAGE];
        loop {
            let now = time_ms();
            let mut next = u64::MAX;
            self.progress(100);
            // The picture stays until the desktop draws over it.
            if self.splash.as_ref().is_some_and(Splash::is_over) {
                self.splash = None;
            } else if self.splash.is_some() {
                next = now + SPLASH_MS;
            }
            for i in 0..PROGRAMS.len() {
                let can_show = env::screen().is_some() && self.splash.is_none();
                let wanted = self.pids[i].is_none() && (PROGRAMS[i] != "wm" || can_show);
                if wanted && self.start_at[i] <= now {
                    self.start_program(i);
                }
                if wanted && self.pids[i].is_none() {
                    next = next.min(self.start_at[i]);
                }
            }
            for i in 0..self.services.len() {
                if self.services[i].start_at.is_some_and(|at| at <= now) {
                    let _ = self.start_service(i);
                }
                next = next.min(self.services[i].start_at.unwrap_or(u64::MAX));
            }
            self.send_kept();
            if self.services.iter().any(|s| s.missing > 0 && s.clients.is_some()) {
                next = next.min(now + RETRY_MS);
            }
            if !self.desktop_ok && self.sysd_init.is_some() {
                if let Some(at) = self.wm_started_at {
                    let due = at.saturating_add(DESKTOP_OK_MS);
                    if now >= due {
                        self.desktop_ok = true;
                    } else {
                        next = next.min(due);
                    }
                }
            }
            if self.desktop_ok && !self.desktop_ok_sent {
                if let Some(sysd) = self.sysd_init {
                    match sysd.try_send(&[sys::request::DESKTOP_OK]) {
                        Ok(()) | Err(SysError::Closed) => self.desktop_ok_sent = true,
                        Err(_) => next = next.min(now + RETRY_MS),
                    }
                } else {
                    self.desktop_ok_sent = true;
                }
            }
            let wait = match next {
                u64::MAX => Wait::Forever,
                at => Wait::Ms(at.saturating_sub(time_ms())),
            };
            match receive_any(self.ends, self.ends, &mut buf, wait) {
                Ok((r, _)) => self.message(&buf[..r.len], r),
                Err(SysError::TimedOut) => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn start_program(&mut self, i: usize) {
        let is_desktop = PROGRAMS[i] == "wm";
        // The serial port is a way in like the desktop.
        let login = [String::from("login")];
        let command = Command {
            screen: env::screen().filter(|_| is_desktop),
            installs: is_desktop,
            sound: if is_desktop { self.sound } else { env::sound() },
            services: Some(if is_desktop { self.desktop } else { self.admin }),
            system: (!is_desktop).then_some(self.sysd_admin).flatten(),
            updates: is_desktop.then_some(self.updated).flatten(),
            ..Command::new(PROGRAMS[i], if is_desktop { &[] } else { &login })
        };
        match command.start() {
            Ok(pid) => {
                self.pids[i] = Some(pid);
                if is_desktop {
                    self.wm_started_at = Some(time_ms());
                }
            }
            Err(e) => {
                eprintln!("init: cannot start {}: {e:?}", PROGRAMS[i]);
                self.start_at[i] = time_ms() + 500;
            }
        }
    }
}

/// Returns only if the computer stays on. `has_files`: there are changes that may be lost.
fn power_off(restart: bool, has_files: bool) -> String {
    let Some(right) = env::power() else { return "not possible here".into() };
    match files::sync_within(SAVE_MS) {
        // Before the password was typed, nothing is open.
        Ok(()) | Err(files::FileError::Fs(files::FsError::Locked)) => {}
        Err(_) if !has_files => {}
        Err(e) => return alloc::format!("files cannot be saved: {e}"),
    }
    println!("{}", if restart { "Starting anew." } else { "Turning off." });
    // Until it was written.
    sleep_ms(100);
    alloc::format!("this computer cannot do it ({:?})", power(right, restart))
}

/// Creates the usual folders and takes over what the first version of VayraOS saved on
/// its own disk, which stays as it is. The settings come last: they mark the end.
fn prepare_disk() -> Outcome {
    const NOTES: &str = "/Documents/Notes.txt";
    trees::make_folders("/Documents")?;
    let mut theme = 0;
    if let Ok(sector) = env::old_state().try_into() {
        let (old_theme, note) = legacy::decode(sector);
        theme = old_theme as usize;
        if !note.is_empty() && files::stat(NOTES).is_err() {
            say(NOTES, files::create(NOTES))?;
            say(NOTES, files::write(NOTES, 0, note))?;
            println!("Your note from the old desktop is now in {NOTES}.");
        }
    }
    settings::save_theme(if theme < gfx::theme::THEMES.len() { theme } else { 0 })
}
