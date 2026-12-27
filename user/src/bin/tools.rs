//! Small commands. The name the program was started with selects one.
#![no_std]
#![no_main]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::env::output;
use vayra_user::files::{self, file_name, full_path, join, Kind};
use vayra_user::trees::{self, say, Outcome};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    let Some((name, args)) = env::args().split_first() else { return 2 };
    let (flags, args): (Vec<&str>, Vec<&str>) = match name.as_str() {
        "echo" => (Vec::new(), args.iter().map(String::as_str).collect()),
        _ => args.iter().map(String::as_str).partition(|a| a.starts_with('-') && a.len() > 1),
    };
    let allowed = match name.as_str() {
        "ls" => "-l",
        "rm" | "cp" => "-r",
        "mkdir" => "-p",
        _ => "",
    };
    if let Some(unknown) = flags.iter().find(|f| **f != allowed) {
        eprintln!("{name}: unknown option {unknown}");
        return 2;
    }
    let flag = !flags.is_empty();
    let result = match name.as_str() {
        "ls" => ls(&args, flag),
        "cat" => cat(&args),
        "cp" => cp(&args, flag),
        "mv" => mv(&args),
        "rm" => each(&args, |p| if flag { trees::remove(p) } else { say(p, files::remove(p)) }),
        "mkdir" => each(&args, |p| if flag { trees::make_folders(p) } else { say(p, files::make_folder(p)) }),
        "touch" => each(&args, |p| match files::stat(p) {
            Ok(_) => Ok(()),
            Err(_) => say(p, files::create(p)),
        }),
        "echo" => {
            println!("{}", args.join(" "));
            Ok(())
        }
        "ps" => ps(),
        "free" => {
            let (free, total) = memory();
            println!("{} KiB free of {} KiB", free / 1024, total / 1024);
            Ok(())
        }
        "df" => files::usage().map(print_usage).map_err(|e| format!("{e}")),
        "sync" => files::sync().map_err(|e| format!("{e}")),
        "check" => files::check().map_err(|e| format!("{e}")).map(|u| {
            println!("No errors found.");
            print_usage(u);
        }),
        "sum" => each(&args, |p| {
            let (mut sum, mut at) = (0, 0);
            loop {
                let part = say(p, files::read(p, at))?;
                if part.is_empty() {
                    break;
                }
                sum = new_os_hal::crc::extend(sum, &part);
                at += part.len() as u64;
            }
            println!("{sum:08x} {at} {p}");
            Ok(())
        }),
        "net" => net::status().map(|s| env::output(s.as_bytes())).map_err(|e| format!("{e}")),
        "uname" => {
            println!("VayraOS 0.2 aarch64, {} CPU(s)", cpu_count());
            Ok(())
        }
        _ => Err("unknown command".into()),
    };
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{name}: {message}");
            1
        }
    }
}

/// Applies `f` to every path, reports each failure, and carries on.
fn each(paths: &[&str], f: impl Fn(&str) -> Outcome) -> Outcome {
    if paths.is_empty() {
        return Err("needs at least one name".into());
    }
    let mut last = Ok(());
    for p in paths {
        if let Err(e) = f(&full_path(p)) {
            if let Err(earlier) = core::mem::replace(&mut last, Err(e)) {
                eprintln!("{earlier}");
            }
        }
    }
    last
}

fn print_usage(u: files::Usage) {
    let kib = |blocks: u64| blocks * 4;
    println!("{} KiB free of {} KiB", kib(u.free_blocks), kib(u.total_blocks));
    println!("{} file(s), {} folder(s)", u.files, u.dirs - 1); // Without `/`.
}

fn ls(args: &[&str], long: bool) -> Outcome {
    let here = ["."];
    let args = if args.is_empty() { &here[..] } else { args };
    each(args, |path| {
        let stat = say(path, files::stat(path))?;
        let show = |name: &str, s: files::Stat| {
            let mark = if s.kind == Kind::Dir { "/" } else { "" };
            match (long, s.kind) {
                (false, _) => println!("{name}{mark}"),
                (true, Kind::Dir) => println!("{:>12}  {name}{mark}", "folder"),
                (true, Kind::File) => println!("{:>12}  {name}", s.size),
            }
        };
        if stat.kind == Kind::File {
            show(file_name(path), stat);
            return Ok(());
        }
        if args.len() > 1 {
            println!("{path}:");
        }
        for e in say(path, files::list(path))? {
            show(&e.name, e.stat);
        }
        Ok(())
    })
}

fn cat(args: &[&str]) -> Outcome {
    if args.is_empty() {
        while let Some(line) = env::read_line() {
            output(line.as_bytes());
        }
        return Ok(());
    }
    each(args, |path| {
        let mut at = 0;
        loop {
            let part = say(path, files::read(path, at))?;
            if part.is_empty() {
                return Ok(());
            }
            output(&part);
            at += part.len() as u64;
        }
    })
}

/// Where `from` ends up when copied or moved to `to`.
fn destination(from: &str, to: &str) -> String {
    match files::stat(to) {
        Ok(s) if s.kind == Kind::Dir => join(to, file_name(from)),
        _ => to.into(),
    }
}

fn two(args: &[&str]) -> Result<(String, String), String> {
    match args {
        [from, to] => {
            let (from, to) = (full_path(from), full_path(to));
            let to = destination(&from, &to);
            Ok((from, to))
        }
        _ => Err("needs two names: from and to".into()),
    }
}

fn mv(args: &[&str]) -> Outcome {
    let (from, to) = two(args)?;
    say(&from, files::rename(&from, &to))
}

fn cp(args: &[&str], recursive: bool) -> Outcome {
    let (from, to) = two(args)?;
    if say(&from, files::stat(&from))?.kind == Kind::Dir && !recursive {
        return Err(format!("{from}: is a folder (use cp -r)"));
    }
    trees::copy(&from, &to)
}

fn ps() -> Outcome {
    let list = processes().map_err(|e| format!("{e:?}"))?;
    println!("{:>5} {:>6} {:>8}  {:<8} NAME", "PID", "PARENT", "MEMORY", "STATE");
    for p in list {
        let len = p.name.iter().position(|b| *b == 0).unwrap_or(p.name.len());
        let name = core::str::from_utf8(&p.name[..len]).unwrap_or("?");
        let state = if p.active != 0 { "active" } else { "waiting" };
        println!("{:>5} {:>6} {:>6} K  {:<8} {}", p.pid, p.parent, p.memory_kib, state, name);
    }
    Ok(())
}
