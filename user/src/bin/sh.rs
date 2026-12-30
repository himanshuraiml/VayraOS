//! The command shell. Its language is in `new_os_hal::shell`; here are the programs, files
//! and commands that belong to it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use new_os_hal::shell::{self, common_start, Host, Script, Shell, Stage};
use vayra_user::env::{pipe, Command, Edit, Edited, Interrupt, OtherInput};
use vayra_user::files::{self, FileError, FsError, Kind};
use vayra_user::*;

entry!(main);

const HELP: &str = "\
Files:   ls  cat  cp  mv  rm  mkdir  touch  zip  unzip  tar
Text:    echo  grep  sort  head  tail  wc
System:  ps  free  df  sync  check  uname  net  service  sysupdate  sleep
Network: get URL [FILE]   (FILE - shows it)
Shell:   cd  pwd  clear  history  alias  export  env  help  exit
Windows: edit FILE   files FOLDER   view PICTURE   pdf FILE   notify TEXT
Demo:    hello  crash

a | b    b reads what a writes     < file   read from a file
> file   write output to a file    >> file  add to a file
*.txt    names of files            $NAME    value of NAME=value
sh FILE  run a script, with  if  while  for  test  read
a &      run a in the background    jobs  wait  fg  kill  (kill 1: ends job 1)
Tab      complete a name           Up, Down earlier commands
Ctrl-C   stop a program            Ctrl-D   end of typed input";

/// What this program does itself, apart from the words of the language.
const OWN: [&str; 20] = [
    "cd", "pwd", "clear", "help", "history", "alias", "unalias", "export", "unset", "env", "read",
    "service", "exit", "source", "shutdown", "restart", "jobs", "wait", "fg", "kill",
];
/// For completing names.
const PROGRAMS: &[&str] = &[
    "activity", "archive", "browser", "calc", "cat", "check", "cp", "crash", "df", "echo", "edit",
    "files", "free", "get", "grep", "head", "hello", "link", "ls", "mkdir", "music", "mv", "net",
    "notify", "pdf", "play", "ps", "rm", "settings", "sh", "sleep", "sort", "sum", "sync", "sysupdate", "tail", "tar", "term",
    "touch", "uname", "unzip", "video", "view", "wc", "zip",
];
/// Runs whenever somebody starts to type commands.
const PROFILE: &str = "/Documents/.profile";
const MAX_HISTORY: usize = 200;
/// As in other shells: Ctrl-C, and no such command.
const INTERRUPTED: i32 = 130;
const NOT_FOUND: i32 = 127;

/// How often it looks for Ctrl-C while it waits for what runs in the background.
const LOOK_MS: u64 = 100;
/// Characters of a job in lists.
const JOB_TEXT: usize = 60;

/// Returns once the user is known, if there is a password.
fn login() {
    while files::needs_password() {
        let Some(line) = env::read_secret("Password: ") else {
            println!();
            continue;
        };
        match files::unlock(line.trim_end_matches('\n')) {
            Ok(()) => return,
            Err(FileError::Fs(FsError::Denied)) => println!("Wrong password."),
            Err(e) => {
                eprintln!("{e}");
                sleep_ms(1000);
            }
        }
    }
}

fn main(_: u64) -> u32 {
    let args: Vec<&str> = env::args().iter().skip(1).map(String::as_str).collect();
    let mut host = Machine::default();
    if let Some(state) = env::take_state() {
        // A part of what another shell runs.
        let Some((script, more)) = Script::decode(&state) else { return 2 };
        host.learn(more);
        return Shell::run_script(script, &mut host) as u32;
    }
    let owned = |args: &[&str]| args.iter().map(|a| String::from(*a)).collect::<Vec<_>>();
    match &args[..] {
        [] | ["login"] => {}
        ["-c", text, rest @ ..] => {
            let mut shell = Shell::new(owned(&[&["sh"], rest].concat()));
            shell.run(text, &mut host);
            return shell.status as u32;
        }
        [file, ..] => {
            let text = match host.script(file) {
                Ok(text) => text,
                Err(e) => {
                    eprintln!("sh: {e}");
                    return NOT_FOUND as u32;
                }
            };
            let mut shell = Shell::new(owned(&args));
            shell.run(&text, &mut host);
            return shell.status as u32;
        }
    }
    if !env::is_interactive() {
        // Commands from a pipe or a file.
        let mut shell = Shell::new(owned(&["sh"]));
        let mut text = Vec::new();
        while let Some(part) = env::read_input() {
            text.extend(part);
        }
        shell.run(&String::from_utf8_lossy(&text), &mut host);
        return shell.status as u32;
    }
    if args == ["login"] {
        login();
    }
    println!("VayraOS shell. Type help for a list of commands.");
    talk(&mut host)
}

/// Reads and runs commands of the user.
fn talk(host: &mut Machine) -> u32 {
    let mut shell = Shell::new(Vec::from(["sh".into()]));
    if files::stat(PROFILE).is_ok() && !shell.run(&format!(". {PROFILE}"), host) {
        host.stopped = false;
    }
    shell.status = 0;
    // What was typed so far, if it goes on in the next line.
    let mut text = String::new();
    loop {
        host.tell_ended();
        let prompt = if text.is_empty() { format!("{}$ ", env::folder()) } else { "> ".into() };
        env::output(prompt.as_bytes());
        let line = match edit(host, &prompt) {
            Some(line) => line,
            None if env::console().is_none() => return 1,
            None => {
                println!();
                text.clear();
                continue;
            }
        };
        if line.starts_with('\x03') {
            text.clear();
            continue;
        }
        text += &line;
        match shell::check(&text, &|name| host.alias(name)) {
            Err(shell::Error::Incomplete) => continue,
            _ if text.trim().is_empty() => {
                text.clear();
                continue;
            }
            _ => {}
        }
        if host.history.len() == MAX_HISTORY {
            host.history.remove(0);
        }
        host.history.push(text.trim_end().into());
        host.stopped = false;
        host.interrupt = Interrupt::watch();
        let go_on = shell.run(&core::mem::take(&mut text), host);
        host.interrupt = None;
        if !go_on && !host.stopped {
            return shell.status as u32;
        }
    }
}

/// A line from the user, for whom names are completed. `None` at the end of input.
fn edit(host: &Machine, prompt: &str) -> Option<String> {
    let mut answer = env::edit_line(Edit::New);
    loop {
        let (before, after) = match answer {
            Edited::Line(line) => return Some(line),
            Edited::End => return None,
            Edited::Tab(before, after) => (before, after),
        };
        let (insert, choices) = complete(host, &before);
        // There may be a blank after the word already.
        let insert = insert.strip_suffix(' ').filter(|_| after.starts_with(' ')).unwrap_or(&insert);
        answer = if choices.is_empty() {
            env::edit_line(Edit::Insert(insert))
        } else {
            println!();
            print_columns(&choices);
            env::output(prompt.as_bytes());
            env::edit_line(Edit::Redraw)
        };
    }
}

fn print_columns(names: &[String]) {
    const WIDTH: usize = 78;
    const MOST: usize = 200;
    let width = |n: &str| new_os_hal::text::text_width(n);
    let column = names.iter().take(MOST).map(|n| width(n) + 2).max().unwrap_or(1);
    let count = (WIDTH / column).max(1);
    for row in names[..names.len().min(MOST)].chunks(count) {
        let mut line = String::new();
        for name in row {
            line += name;
            (width(name)..column).for_each(|_| line.push(' '));
        }
        println!("{}", line.trim_end());
    }
    if names.len() > MOST {
        println!("... and {} more", names.len() - MOST);
    }
}

/// What to insert for the word before the cursor, or what there is to choose from.
fn complete(host: &Machine, before: &str) -> (String, Vec<String>) {
    let typed = shell::partial(before);
    let (folder, start) = match typed.word.rfind('/') {
        Some(slash) => typed.word.split_at(slash + 1),
        None => ("", &typed.word[..]),
    };
    let mut names: Vec<String> = Vec::new();
    if typed.is_command && folder.is_empty() {
        let aliases = host.aliases.iter().map(|a| a.0.as_str());
        let all = OWN.iter().chain(PROGRAMS).copied().chain(aliases);
        names.extend(all.filter(|n| n.starts_with(start)).map(String::from));
    } else {
        let path = files::full_path(if folder.is_empty() { "." } else { folder });
        for e in files::list(&path).unwrap_or_default() {
            if e.name.starts_with(start) && (start.starts_with('.') || !e.name.starts_with('.')) {
                let slash = if e.stat.kind == Kind::Dir { "/" } else { "" };
                names.push(format!("{}{slash}", e.name));
            }
        }
    }
    names.sort();
    names.dedup();
    let rest = &common_start(&names)[if names.is_empty() { 0 } else { start.len() }..];
    let last = names.len() == 1 && !names[0].ends_with('/');
    if rest.is_empty() && names.len() > 1 {
        return (String::new(), names);
    }
    (if names.is_empty() { String::new() } else { typed.insert(rest, last) }, Vec::new())
}

/// The state of the shell that is not part of the language.
#[derive(Default)]
struct Machine {
    /// Variables that programs do not get.
    own: Vec<(String, String)>,
    aliases: Vec<(String, String)>,
    history: Vec<String>,
    /// Where output goes, one in the other. Without any, to where the shell writes itself.
    sinks: Vec<Sink>,
    /// For each redirection: the input from before, if it has another one, and whether it has a
    /// sink.
    redirected: Vec<(Option<OtherInput>, bool)>,
    interrupt: Option<Interrupt>,
    stopped: bool,
    /// It runs a part of what another shell runs. Ctrl-C ends it with everything it has started.
    is_part: bool,
    jobs: Vec<Job>,
    /// Pid of the last job.
    last: String,
}

enum Sink {
    /// Of `$( )`.
    Memory(Vec<u8>),
    /// Everything adds to this file.
    File(String),
}

/// Something in the background.
struct Job {
    number: usize,
    pid: u64,
    text: String,
    /// Closed once it has ended.
    running: Cap,
    status: Option<i32>,
    /// From `$( )`: the user is told nothing.
    is_quiet: bool,
}

/// Status and output of a command that the shell does itself.
type Done = Result<(i32, String), String>;

impl Host for Machine {
    fn variable(&self, name: &str) -> Option<String> {
        if name == "!" {
            return Some(self.last.clone());
        }
        let own = self.own.iter().find(|v| v.0 == name).map(|v| v.1.clone());
        own.or_else(|| env::variable(name).map(String::from))
    }

    fn set_variable(&mut self, name: &str, value: &str) {
        if env::variable(name).is_some() {
            return env::set_variable(name, Some(value));
        }
        self.own.retain(|v| v.0 != name);
        self.own.push((name.into(), value.into()));
    }

    fn alias(&self, name: &str) -> Option<String> {
        self.aliases.iter().find(|a| a.0 == name).map(|a| a.1.clone())
    }

    fn names(&mut self, folder: &str) -> Vec<String> {
        let all = files::list(&files::full_path(folder)).unwrap_or_default();
        all.into_iter().map(|e| e.name).collect()
    }

    fn is_folder(&mut self, path: &str) -> Option<bool> {
        files::stat(&files::full_path(path)).ok().map(|s| s.kind == Kind::Dir)
    }

    fn script(&mut self, path: &str) -> Result<String, String> {
        const MOST: u64 = 1 << 20;
        let path = files::full_path(path);
        let stat = trees::say(&path, files::stat(&path))?;
        if stat.size > MOST {
            return Err(format!("{path}: too large for a script"));
        }
        let content = trees::say(&path, files::read_all(&path))?;
        String::from_utf8(content).map_err(|_| format!("{path}: this is not a script"))
    }

    fn collect(&mut self, on: bool) -> Vec<u8> {
        if on {
            self.sinks.push(Sink::Memory(Vec::new()));
            return Vec::new();
        }
        match self.sinks.pop() {
            Some(Sink::Memory(all)) => all,
            _ => Vec::new(),
        }
    }

    fn interrupted(&mut self) -> bool {
        self.stopped |= self.interrupt.as_ref().is_some_and(|i| i.happened());
        self.stopped
    }

    fn error(&mut self, message: &str) {
        eprintln!("{message}");
    }

    fn run(&mut self, stages: Vec<Stage>) -> i32 {
        self.look_after_jobs();
        self.run_all(stages).unwrap_or_else(|(status, message)| {
            eprintln!("{message}");
            status
        })
    }

    fn start(&mut self, script: Script) -> i32 {
        self.look_after_jobs();
        self.start_job(&script).map_or_else(
            |e| {
                eprintln!("{}: cannot start: {e:?}", script.text);
                1
            },
            |_| 0,
        )
    }

    fn redirect(&mut self, input: Option<String>, output: Option<(String, bool)>) -> Result<(), String> {
        let input = input.map(|p| check_input(&p)).transpose()?;
        let output = output.map(|(p, append)| (files::full_path(&p), append));
        if let Some((path, append)) = &output {
            prepare_output(path, *append)?;
        }
        self.redirected.push((input.map(env::redirect_input), output.is_some()));
        self.sinks.extend(output.map(|o| Sink::File(o.0)));
        Ok(())
    }

    fn end_redirect(&mut self) {
        let Some((input, output)) = self.redirected.pop() else { return };
        input.map(env::restore_input);
        if output {
            self.sinks.pop();
        }
    }
}

/// The full path of a file to read from.
fn check_input(path: &str) -> Result<String, String> {
    let path = files::full_path(path);
    match files::stat(&path) {
        Ok(s) if s.kind == Kind::Dir => Err(format!("{path}: is a folder")),
        Ok(_) => Ok(path),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

/// What a program returned, if it is not a crash. Tells the user about that.
fn code(name: &str, status: u64) -> i32 {
    match fault_class(status) {
        Some(class) => {
            eprintln!("{name} crashed (fault class {class:#x})");
            1
        }
        None if status == STATUS_KILLED => {
            eprintln!("{name} stopped");
            INTERRUPTED
        }
        None => status as i32,
    }
}

impl Machine {
    // --- Shells of their own ---

    /// What another shell has to know, for [`Self::learn`].
    fn knowledge(&self) -> Vec<String> {
        let pairs = self.own.iter().chain(&self.aliases).flat_map(|(n, v)| [n.clone(), v.clone()]);
        [self.last.clone(), format!("{}", self.own.len())].into_iter().chain(pairs).collect()
    }

    fn learn(&mut self, all: Vec<String>) {
        self.is_part = true;
        let mut all = all.into_iter();
        self.last = all.next().unwrap_or_default();
        let count = all.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let mut pairs = Vec::new();
        while let (Some(name), Some(value)) = (all.next(), all.next()) {
            pairs.push((name, value));
        }
        self.aliases = pairs.split_off(count.min(pairs.len()));
        self.own = pairs;
    }

    /// Starts a shell for `script`; the rest is as in `like`.
    fn start_part(&self, script: &Script, like: Command) -> Result<u64, SysError> {
        let data = script.encode(self.knowledge());
        let memory = share(&data)?;
        let started = Command { name: "sh", args: &[], state: Some((memory, data.len() as u32)), ..like }.start();
        let _ = memory.close();
        started
    }

    // --- In the background ---

    fn start_job(&mut self, script: &Script) -> Result<(), SysError> {
        let (to, input) = pipe()?;
        let _ = to.close(); // It has no input, so that what is typed is for the others.
        let ends = pipe().and_then(|(held, running)| {
            // `$( )` has to wait for this, too.
            let collect = matches!(self.sinks.last(), Some(Sink::Memory(_))).then(pipe).transpose()?;
            Ok((held, running, collect))
        });
        let started = ends.and_then(|(held, running, collect)| {
            let file = match self.sinks.last() {
                Some(Sink::File(path)) => Some(path.as_str()),
                _ => None,
            };
            let like = Command {
                input_pipe: Some(input),
                output: file,
                output_pipe: collect.map(|c| c.0),
                same_output: true,
                ready: Some(held),
                ..Command::new("sh", &[])
            };
            let pid = self.start_part(script, like);
            let _ = held.close();
            collect.map(|c| c.0.close());
            pid.map(|pid| (pid, running, collect.map(|c| c.1))).inspect_err(|_| {
                let _ = running.close();
                collect.map(|c| c.1.close());
            })
        });
        let _ = input.close();
        let (pid, running, collect) = started?;
        let number = self.jobs.iter().map(|j| j.number).max().unwrap_or(0) + 1;
        let mut text = script.text.replace('\n', " ");
        if let Some((end, _)) = text.char_indices().nth(JOB_TEXT) {
            text.truncate(end);
            text += "...";
        }
        let is_quiet = self.interrupt.is_none() || collect.is_some();
        if !is_quiet {
            println!("[{number}] {text}");
        }
        self.last = format!("{pid}");
        self.jobs.push(Job { number, pid, text, running, status: None, is_quiet });
        collect.into_iter().for_each(|from| self.collect_from(from));
        Ok(())
    }

    /// Notes which jobs have ended.
    fn look_after_jobs(&mut self) {
        for job in self.jobs.iter_mut().filter(|j| j.status.is_none()) {
            if receive_any(job.running, job.running, &mut [0; 8], Wait::Never).err() == Some(SysError::Closed) {
                job.end();
            }
        }
    }

    /// Tells the user which jobs have ended, and forgets them.
    fn tell_ended(&mut self) {
        self.look_after_jobs();
        self.jobs.retain(|job| {
            if job.status.is_some() && !job.is_quiet {
                println!("{}", job.line());
            }
            job.status.is_none()
        });
    }

    /// Where the job is that the user means: `%` and its number, its pid, or just its number.
    fn job(&self, typed: &str) -> Result<usize, String> {
        let find = |what: &dyn Fn(&Job) -> bool| self.jobs.iter().position(what);
        let found = match typed.strip_prefix('%') {
            Some(number) => number.parse().ok().and_then(|n| find(&|j| j.number == n)),
            None => typed.parse::<u64>().ok().and_then(|n| {
                find(&|j| j.pid == n).or_else(|| find(&|j| j.number as u64 == n))
            }),
        };
        found.ok_or_else(|| format!("{typed}: no such job (try jobs)"))
    }

    /// Waits for a job and forgets it. Returns its status, or `None` after Ctrl-C.
    fn wait_for(&mut self, i: usize) -> Option<i32> {
        while self.jobs[i].status.is_none() {
            let end = self.jobs[i].running.receive_within(&mut [0; 8], LOOK_MS);
            if end.err() == Some(SysError::Closed) {
                self.jobs[i].end();
            } else if self.interrupted() {
                return None;
            }
        }
        self.jobs.remove(i).status
    }

    fn collect_from(&mut self, from: Cap) {
        let mut buf = alloc::vec![0; MAX_MESSAGE];
        while let Ok(r) = from.receive(&mut buf) {
            if let Some(Sink::Memory(all)) = self.sinks.last_mut() {
                all.extend_from_slice(&buf[..r.len]);
            }
        }
        let _ = from.close();
    }
}

impl Job {
    /// The program is gone already, so this does not wait.
    fn end(&mut self) {
        let status = wait(self.pid).unwrap_or(1);
        let _ = self.running.close();
        self.status = Some(match fault_class(status) {
            Some(_) => 1,
            None if status == STATUS_KILLED => INTERRUPTED,
            None => status as i32,
        });
    }

    fn line(&self) -> String {
        let state = match self.status {
            None => "running".into(),
            Some(0) => "done".into(),
            Some(INTERRUPTED) => "stopped".into(),
            Some(status) => format!("failed ({status})"),
        };
        format!("[{}] {state}: {}", self.number, self.text)
    }
}

impl Machine {
    fn run_all(&mut self, stages: Vec<Stage>) -> Result<i32, (i32, String)> {
        let fails = |message: String| (1, message);
        // Files first: if one is wrong, nothing runs.
        let mut files = Vec::new();
        for stage in &stages {
            let input = stage.input.as_ref().map(|p| check_input(p)).transpose().map_err(fails)?;
            let output = stage.output.as_ref().map(|(p, append)| (files::full_path(p), *append));
            if let Some((path, append)) = &output {
                prepare_output(path, *append).map_err(fails)?;
            }
            files.push((input, output));
        }
        let mut pids = Vec::new();
        let mut names = Vec::new();
        let mut feeders = Vec::new();
        let mut from: Option<Cap> = None;
        let mut result = Ok(0);
        let last = stages.len() - 1;
        let mut collect = None;
        let is_collected = match self.sinks.last() {
            Some(Sink::File(path)) if files[last].1.is_none() => {
                files[last].1 = Some((path.clone(), true));
                false
            }
            Some(Sink::Memory(_)) => true,
            _ => false,
        };
        for (i, (stage, (input, output))) in stages.iter().zip(&files).enumerate() {
            let is_last = i == last;
            let mut to = None;
            let mut next = None;
            if !is_last || is_collected && output.is_none() {
                match pipe() {
                    Ok((write, read)) if is_last => (to, collect) = (Some(write), Some(read)),
                    Ok((write, read)) => (to, next) = (Some(write), Some(read)),
                    Err(e) => {
                        result = Err(fails(format!("cannot make a pipe: {e:?}")));
                        break;
                    }
                }
            }
            // The next program gets nothing from a file if there is a pipe, and the other
            // way round.
            let output_pipe = to.filter(|_| output.is_none());
            // One that does not start is told to the user, and the others get nothing from it.
            if let Err((_, message)) = core::mem::replace(&mut result, Ok(0)) {
                eprintln!("{message}");
            }
            match self.stage(stage, input.as_deref(), output.as_ref(), from, output_pipe, is_last) {
                Ok(Started::Program(pid)) => {
                    pids.push(pid);
                    names.push((pid, stage.words.first().cloned().unwrap_or_default()));
                }
                Ok(Started::Done(status, text)) => {
                    result = Ok(status);
                    match output_pipe {
                        // It may have to wait for the others.
                        Some(to) => {
                            if let Ok(kept) = to.restrict(Rights::WRITE) {
                                feeders.extend(thread::spawn(move || {
                                    let parts = text.as_bytes().chunks(DISK_BLOCK);
                                    let _ = parts.map(|p| kept.send(p)).find(|r| r.is_err());
                                    let _ = kept.close();
                                }));
                            }
                        }
                        None => result = write(&text, output.as_ref()).map(|_| status).map_err(fails),
                    }
                }
                Err(e) => result = Err(e),
            }
            for cap in [to, from].into_iter().flatten() {
                let _ = cap.close();
            }
            from = next;
        }
        if let Some(cap) = from {
            let _ = cap.close();
        }
        if !pids.is_empty() && !self.is_part {
            env::set_foreground(&pids);
        }
        if let Some(from) = collect {
            self.collect_from(from);
        }
        drop(feeders);
        for (pid, name) in names {
            let status = wait(pid).unwrap_or(1);
            let code = code(&name, status);
            self.stopped |= code == INTERRUPTED;
            // Unless the last one is a command of the shell or did not start.
            if pids.last() == Some(&pid) && result == Ok(0) {
                result = Ok(code);
            }
            // As in `while true; do cat large; done | head`.
            self.stopped |= code != 0 && self.sinks.is_empty() && env::output_is_gone();
        }
        env::take_back_input();
        result
    }

    fn stage(
        &mut self,
        stage: &Stage,
        input: Option<&str>,
        output: Option<&(String, bool)>,
        from: Option<Cap>,
        to: Option<Cap>,
        is_last: bool,
    ) -> Result<Started, (i32, String)> {
        let Some((name, args)) = stage.words.split_first() else {
            return Ok(Started::Done(0, String::new())); // Only `> file`.
        };
        let like = Command {
            input,
            input_pipe: from.filter(|_| input.is_none()),
            same_input: from.is_none(),
            output: output.map(|o| o.0.as_str()),
            output_pipe: to,
            same_output: is_last,
            ..Command::new(name, args)
        };
        if let Some(script) = &stage.script {
            let started = self.start_part(script, like);
            return started.map(Started::Program).map_err(|e| (1, format!("{name}: cannot start: {e:?}")));
        }
        if let Some(done) = self.own_command(name, args, input, from.is_some()) {
            let (status, text) = done.map_err(|e| (1, format!("{name}: {e}")))?;
            return Ok(Started::Done(status, text));
        }
        // A script is a file, and is named with its folder.
        let mut script = Vec::new();
        let (program, args) = match name.contains('/') {
            true => {
                script.push(files::full_path(name));
                script.extend_from_slice(args);
                ("sh", &script[..])
            }
            false => (name.as_str(), args),
        };
        let before: Vec<_> = stage.variables.iter().map(|(n, _)| (n, env::variable(n).map(String::from))).collect();
        stage.variables.iter().for_each(|(name, value)| env::set_variable(name, Some(value)));
        // Only the serial shell holds `env::system()`, and only `sysupdate` receives it.
        let system = (program == "sysupdate").then(env::system).flatten();
        let started = Command { name: program, args, system, ..like }.start();
        before.into_iter().rev().for_each(|(name, value)| env::set_variable(name, value.as_deref()));
        started.map(Started::Program).map_err(|e| match e {
            SysError::NotFound => (NOT_FOUND, format!("{name}: no such command (try help)")),
            SysError::NoMemory => (1, format!("{name}: not enough memory")),
            SysError::Invalid => (1, format!("{name}: too much after the name")),
            e => (1, format!("{name}: cannot start: {e:?}")),
        })
    }

    /// What the shell does itself. `None` if it is the name of a program.
    fn own_command(&mut self, name: &str, args: &[String], input: Option<&str>, piped: bool) -> Option<Done> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let list = |all: &[(String, String)]| {
            let mut lines: Vec<String> = all.iter().map(|(n, v)| format!("{n}={v}\n")).collect();
            lines.sort();
            Ok((0, lines.concat()))
        };
        let nothing = Ok((0, String::new()));
        Some(match (name, &args[..]) {
            ("cd", _) => change_folder(args.first().unwrap_or(&"/")).map(|_| (0, String::new())),
            ("clear", _) => Ok((0, "\x0c".into())),
            ("help", _) => Ok((0, format!("{HELP}\n"))),
            ("pwd", _) => Ok((0, format!("{}\n", env::folder()))),
            ("history", _) => {
                let lines = self.history.iter().enumerate();
                Ok((0, lines.map(|(i, l)| format!("{:>4}  {l}\n", i + 1)).collect()))
            }
            ("env", _) | ("export", []) => list(env::variables()),
            ("export", _) => {
                for arg in &args {
                    let (name, value) = match arg.split_once('=') {
                        Some((name, value)) => (name, String::from(value)),
                        None => (*arg, self.variable(arg).unwrap_or_default()),
                    };
                    if name.is_empty() {
                        return Some(Err(format!("{arg}: this is not a name")));
                    }
                    self.own.retain(|v| v.0 != name);
                    env::set_variable(name, Some(&value));
                }
                nothing
            }
            ("unset", _) => {
                for name in &args {
                    self.own.retain(|v| v.0 != *name);
                    env::set_variable(name, None);
                }
                nothing
            }
            ("alias", []) => list(&self.aliases),
            ("alias", _) => {
                let mut text = String::new();
                for arg in &args {
                    match (arg.split_once('='), self.alias(arg)) {
                        (Some((name, value)), _) if !name.is_empty() => {
                            self.aliases.retain(|a| a.0 != name);
                            self.aliases.push((name.into(), value.into()));
                        }
                        (None, Some(value)) => text += &format!("{arg}={value}\n"),
                        _ => return Some(Err(format!("{arg}: no such alias"))),
                    }
                }
                Ok((0, text))
            }
            ("unalias", _) => {
                self.aliases.retain(|a| !args.contains(&a.0.as_str()));
                nothing
            }
            ("jobs", _) => {
                self.look_after_jobs();
                let lines = self.jobs.iter().map(|j| j.line() + "\n").collect();
                self.jobs.retain(|j| j.status.is_none());
                Ok((0, lines))
            }
            ("wait", []) => {
                while !self.jobs.is_empty() {
                    if self.wait_for(0).is_none() {
                        return Some(Ok((INTERRUPTED, String::new())));
                    }
                }
                nothing
            }
            ("wait", _) => {
                let mut status = 0;
                for arg in &args {
                    status = match self.job(arg) {
                        Ok(i) => self.wait_for(i).unwrap_or(INTERRUPTED),
                        Err(e) => return Some(Err(e)),
                    };
                }
                Ok((status, String::new()))
            }
            ("fg", [] | [_]) => {
                let i = match args.first() {
                    Some(arg) => self.job(arg),
                    None => self.jobs.len().checked_sub(1).ok_or("there are no jobs".into()),
                };
                i.map(|i| {
                    println!("{}", self.jobs[i].text);
                    env::set_foreground(&[self.jobs[i].pid]);
                    let status = self.wait_for(i).unwrap_or(INTERRUPTED);
                    self.stopped |= status == INTERRUPTED;
                    (status, String::new())
                })
            }
            ("kill", []) => Err("use: kill NUMBER (of a job or a program that was started here)".into()),
            ("kill", _) => {
                for arg in &args {
                    let pid = match self.job(arg) {
                        Ok(i) => self.jobs[i].pid,
                        Err(e) => match arg.parse() {
                            Ok(pid) if kill_all(pid).is_ok() => continue,
                            _ => return Some(Err(e)),
                        },
                    };
                    let _ = kill_all(pid);
                }
                nothing
            }
            ("read", _) if piped => Err("use it after | like this: ... | while read NAME; do ...; done".into()),
            ("read", _) => self.read(&args, input),
            ("shutdown", []) => Err(services::power(false)),
            ("restart", []) => Err(services::power(true)),
            ("service", []) => services::list().map(|l| (0, l)),
            ("service", ["restart", name]) => services::restart(name).map(|_| (0, String::new())),
            ("service", _) => Err("use: service, or service restart NAME".into()),
            _ => return None,
        })
    }

    /// Puts the words of a line into variables, the last one getting the rest.
    fn read(&mut self, names: &[&str], input: Option<&str>) -> Done {
        let line = match input {
            Some(path) => {
                let content = trees::say(path, files::read(path, 0))?;
                let end = content.iter().position(|b| *b == b'\n').map_or(content.len(), |i| i + 1);
                Some(String::from_utf8_lossy(&content[..end]).into_owned()).filter(|l| !l.is_empty())
            }
            None => env::read_line(),
        };
        let text = line.as_deref().unwrap_or("");
        let mut rest = text.trim();
        for (i, name) in names.iter().enumerate() {
            let end = rest.find(char::is_whitespace).filter(|_| i + 1 < names.len()).unwrap_or(rest.len());
            self.set_variable(name, &rest[..end]);
            rest = rest[end..].trim_start();
        }
        Ok((line.is_none() as i32, String::new()))
    }
}

enum Started {
    Program(u64),
    /// Status and output.
    Done(i32, String),
}

/// Output of the shell itself.
fn write(text: &str, output: Option<&(String, bool)>) -> Result<(), String> {
    let Some((path, _)) = output else {
        env::output(text.as_bytes());
        return Ok(());
    };
    trees::say(path, files::append(path, text.as_bytes()))
}

fn prepare_output(path: &str, append: bool) -> Result<(), String> {
    let result = match files::stat(path) {
        Ok(s) if s.kind == Kind::Dir => Err(FileError::Fs(FsError::IsADirectory)),
        Ok(_) if append => Ok(()),
        _ => files::create(path),
    };
    result.map_err(|e| format!("{path}: {e}"))
}

fn change_folder(typed: &str) -> Result<(), String> {
    let path = files::full_path(typed);
    match files::stat(&path) {
        Ok(s) if s.kind == Kind::Dir => {
            env::set_folder(path);
            Ok(())
        }
        Ok(_) => Err(format!("{path}: not a folder")),
        Err(e) => Err(format!("{path}: {e}")),
    }
}
