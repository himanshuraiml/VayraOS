//! The command shell. Its language is in `new_os_hal::shell`; here are the programs, files
//! and commands that belong to it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use new_os_hal::shell::{self, common_start, Host, Shell, Stage};
use vayra_user::env::{Command, Edit, Edited, Interrupt};
use vayra_user::files::{self, FileError, FsError, Kind};
use vayra_user::*;

entry!(main);

const HELP: &str = "\
Files:   ls  cat  cp  mv  rm  mkdir  touch  zip  unzip  tar
Text:    echo  grep  sort  head  tail  wc
System:  ps  free  df  sync  check  uname  net  service  sleep
Network: get URL [FILE]   (FILE - shows it)
Shell:   cd  pwd  clear  history  alias  export  env  help  exit
Windows: edit FILE   files FOLDER   view PICTURE   notify TEXT
Demo:    hello  crash

a | b    b reads what a writes     < file   read from a file
> file   write output to a file    >> file  add to a file
*.txt    names of files            $NAME    value of NAME=value
sh FILE  run a script, with  if  while  for  test  read
Tab      complete a name           Up, Down earlier commands
Ctrl-C   stop a program            Ctrl-D   end of typed input";

/// What this program does itself, apart from the words of the language.
const OWN: [&str; 16] = [
    "cd", "pwd", "clear", "help", "history", "alias", "unalias", "export", "unset", "env", "read",
    "service", "exit", "source", "shutdown", "restart",
];
/// For completing names.
const PROGRAMS: &[&str] = &[
    "activity", "archive", "browser", "calc", "cat", "check", "cp", "crash", "df", "echo", "edit",
    "files", "free", "get", "grep", "head", "hello", "link", "ls", "mkdir", "music", "mv", "net",
    "notify", "play", "ps", "rm", "settings", "sh", "sleep", "sort", "sum", "sync", "tail", "tar", "term",
    "touch", "uname", "unzip", "view", "wc", "zip",
];
/// Runs whenever somebody starts to type commands.
const PROFILE: &str = "/Documents/.profile";
const MAX_HISTORY: usize = 200;
/// As in other shells: Ctrl-C, and no such command.
const INTERRUPTED: i32 = 130;
const NOT_FOUND: i32 = 127;

/// Returns once the user is known, if there is a password.
fn login() {
    while files::needs_password() {
        env::output(b"Password: ");
        let Some(line) = env::read_secret() else {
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
    /// Output of `$( )`, one in the other.
    collected: Vec<Vec<u8>>,
    interrupt: Option<Interrupt>,
    stopped: bool,
}

/// Status and output of a command that the shell does itself.
type Done = Result<(i32, String), String>;

impl Host for Machine {
    fn variable(&self, name: &str) -> Option<String> {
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
            self.collected.push(Vec::new());
            return Vec::new();
        }
        self.collected.pop().unwrap_or_default()
    }

    fn interrupted(&mut self) -> bool {
        self.stopped |= self.interrupt.as_ref().is_some_and(|i| i.happened());
        self.stopped
    }

    fn error(&mut self, message: &str) {
        eprintln!("{message}");
    }

    fn run(&mut self, stages: Vec<Stage>) -> i32 {
        self.start(stages).unwrap_or_else(|(status, message)| {
            eprintln!("{message}");
            status
        })
    }
}

/// Both ends of a pipe.
fn pipe() -> Result<(Cap, Cap), SysError> {
    let both = endpoint()?;
    let ends = both.restrict(Rights::WRITE).and_then(|to| Ok((to, both.restrict(Rights::READ)?)));
    let _ = both.close();
    ends
}

impl Machine {
    fn start(&mut self, stages: Vec<Stage>) -> Result<i32, (i32, String)> {
        let fails = |message: String| (1, message);
        // Files first: if one is wrong, nothing runs.
        let mut files = Vec::new();
        for stage in &stages {
            let input = stage.input.as_ref().map(|p| files::full_path(p));
            if let Some(path) = &input {
                match files::stat(path) {
                    Ok(s) if s.kind == Kind::Dir => return Err(fails(format!("{path}: is a folder"))),
                    Ok(_) => {}
                    Err(e) => return Err(fails(format!("{path}: {e}"))),
                }
            }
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
        for (i, (stage, (input, output))) in stages.iter().zip(&files).enumerate() {
            let is_last = i == last;
            let mut to = None;
            let mut next = None;
            if !is_last || !self.collected.is_empty() && output.is_none() {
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
            match self.stage(stage, input.as_deref(), output.as_ref(), from, output_pipe) {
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
        if !pids.is_empty() {
            env::set_foreground(&pids);
        }
        if let Some(from) = collect {
            let mut buf = alloc::vec![0; MAX_MESSAGE];
            while let Ok(r) = from.receive(&mut buf) {
                if let Some(all) = self.collected.last_mut() {
                    all.extend_from_slice(&buf[..r.len]);
                }
            }
            let _ = from.close();
        }
        drop(feeders);
        for (pid, name) in names {
            let status = wait(pid).unwrap_or(1);
            let code = match fault_class(status) {
                Some(class) => {
                    eprintln!("{name} crashed (fault class {class:#x})");
                    1
                }
                None if status == STATUS_KILLED => {
                    eprintln!("{name} stopped");
                    self.stopped = true;
                    INTERRUPTED
                }
                None => status as i32,
            };
            self.stopped |= code == INTERRUPTED;
            // Unless the last one is a command of the shell or did not start.
            if pids.last() == Some(&pid) && result == Ok(0) {
                result = Ok(code);
            }
        }
        result
    }

    fn stage(
        &mut self,
        stage: &Stage,
        input: Option<&str>,
        output: Option<&(String, bool)>,
        from: Option<Cap>,
        to: Option<Cap>,
    ) -> Result<Started, (i32, String)> {
        let Some((name, args)) = stage.words.split_first() else {
            return Ok(Started::Done(0, String::new())); // Only `> file`.
        };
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
        let started = Command {
            input,
            input_pipe: from.filter(|_| input.is_none()),
            output: output.map(|o| o.0.as_str()),
            output_pipe: to,
            ..Command::new(program, args)
        }
        .start();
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
            ("read", _) if piped => Err("cannot be used with |".into()),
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
    let size = trees::say(path, files::stat(path))?.size;
    for (i, part) in text.as_bytes().chunks(DISK_BLOCK).enumerate() {
        trees::say(path, files::write(path, size + (i * DISK_BLOCK) as u64, part))?;
    }
    Ok(())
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
