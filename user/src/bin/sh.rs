//! The command shell.
#![no_std]
#![no_main]

use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::env::Command;
use vayra_user::files::{self, FileError, FsError, Kind};
use vayra_user::*;

entry!(main);

const HELP: &str = "\
Files:   ls  cat  cp  mv  rm  mkdir  touch  echo
System:  ps  free  df  sync  check  uname  net
Network: get URL [FILE]   (FILE - shows it)
Shell:   cd  pwd  clear  help  exit
Windows: edit FILE   files FOLDER
Demo:    hello  crash

> file   write output to a file      >> file  add to a file
\"a b\"    a name with spaces          Ctrl-C   stop a program
Ctrl-D   end of typed input          Page Up  scroll back";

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
    if env::args().get(1).is_some_and(|a| a == "login") {
        login();
    }
    println!("VayraOS shell. Type help for a list of commands.");
    loop {
        env::output(alloc::format!("{}$ ", env::folder()).as_bytes());
        let Some(line) = env::read_line() else {
            if env::console().is_none() {
                return 1;
            }
            println!();
            continue;
        };
        match parse(&line) {
            Ok(words) => {
                if let Err(message) = run(words) {
                    eprintln!("{message}");
                }
            }
            Err(message) => eprintln!("{message}"),
        }
    }
}

enum Word {
    Text(String),
    /// `>` or, if true, `>>`.
    Redirect(bool),
}

fn parse(line: &str) -> Result<Vec<Word>, &'static str> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\\', None | Some('"')) => {
                word.get_or_insert_default().push(chars.next().ok_or("nothing after \\")?)
            }
            ('"' | '\'', None) => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (' ' | '\t' | '>', None) => {
                words.extend(word.take().map(Word::Text));
                if c == '>' {
                    words.push(Word::Redirect(chars.next_if_eq(&'>').is_some()));
                }
            }
            (c, _) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("missing closing quote");
    }
    words.extend(word.map(Word::Text));
    Ok(words)
}

fn run(words: Vec<Word>) -> Result<(), String> {
    let mut args = Vec::new();
    let mut output = None;
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        match (word, output.is_some()) {
            (Word::Text(t), _) => args.push(t),
            (Word::Redirect(append), false) => match words.next() {
                Some(Word::Text(path)) => output = Some((files::full_path(&path), append)),
                _ => return Err("> needs a file name".into()),
            },
            (Word::Redirect(_), true) => return Err("only one > is possible".into()),
        }
    }
    if args.is_empty() {
        return match output {
            Some((path, append)) => prepare_output(&path, append),
            None => Ok(()),
        };
    }
    let name = args.remove(0);
    match name.as_str() {
        "cd" => return change_folder(args.first().map_or("/", String::as_str)),
        "exit" => exit(0),
        "clear" => {
            env::output(b"\x0c");
            return Ok(());
        }
        "help" | "pwd" => {
            let text = if name == "pwd" { env::folder() } else { HELP };
            match output {
                None => println!("{text}"),
                Some(_) => return Err(alloc::format!("{name}: output cannot go to a file")),
            }
            return Ok(());
        }
        _ => {}
    }

    if let Some((path, append)) = &output {
        prepare_output(path, *append)?;
    }
    let command = Command {
        output: output.as_ref().map(|o| o.0.as_str()),
        ..Command::new(&name, &args)
    };
    let pid = command.start().map_err(|e| match e {
        SysError::NotFound => alloc::format!("{name}: no such command (try help)"),
        SysError::NoMemory => alloc::format!("{name}: not enough memory"),
        e => alloc::format!("{name}: cannot start: {e:?}"),
    })?;
    env::set_foreground(pid);
    let status = wait(pid).map_err(|e| alloc::format!("{name}: {e:?}"))?;
    match fault_class(status) {
        Some(class) => Err(alloc::format!("{name} crashed (fault class {class:#x})")),
        None if status == STATUS_KILLED => Err(alloc::format!("{name} stopped")),
        None => Ok(()),
    }
}

fn prepare_output(path: &str, append: bool) -> Result<(), String> {
    let result = match files::stat(path) {
        Ok(s) if s.kind == Kind::Dir => Err(FileError::Fs(FsError::IsADirectory)),
        Ok(_) if append => Ok(()),
        _ => files::create(path),
    };
    result.map_err(|e| alloc::format!("{path}: {e}"))
}

fn change_folder(typed: &str) -> Result<(), String> {
    let path = files::full_path(typed);
    match files::stat(&path) {
        Ok(s) if s.kind == Kind::Dir => {
            env::set_folder(path);
            Ok(())
        }
        Ok(_) => Err(alloc::format!("cd: {path}: not a folder")),
        Err(e) => Err(alloc::format!("cd: {path}: {e}")),
    }
}
