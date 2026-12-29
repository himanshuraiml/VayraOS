//! Small commands. The name the program was started with selects one.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::archives::{self, Format, Progress};
use vayra_user::env::output;
use vayra_user::files::{self, file_name, full_path, join, Kind};
use vayra_user::trees::{self, say, Outcome};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    let Some((name, args)) = env::args().split_first() else { return 2 };
    let all = args;
    let (flags, args): (Vec<&str>, Vec<&str>) = match name.as_str() {
        "echo" | "notify" => (Vec::new(), args.iter().map(String::as_str).collect()),
        _ => args.iter().map(String::as_str).partition(|a| a.starts_with('-') && a.len() > 1),
    };
    if let Some(done) = text_tool(name, all) {
        return done.unwrap_or_else(|message| {
            eprintln!("{name}: {message}");
            2
        });
    }
    if let "zip" | "unzip" | "tar" = name.as_str() {
        // Packing needs more stack than programs usually have; threads have enough.
        let work = thread::spawn(move || archive_tool(name, all));
        return match work.map_or_else(|_| Err("not enough memory".into()), |t| t.join()) {
            Ok(()) => 0,
            Err(message) => {
                eprintln!("{name}: {message}");
                1
            }
        };
    }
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
        "notify" => windows::notify(&args.join(" ")).map_err(|_| "only works in Terminal".into()),
        "uname" => {
            println!("VayraOS 0.2 {}, {} CPU(s)", ARCH, cpu_count());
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

const ZIP: &str = "usage: zip ARCHIVE FILE...";
const UNZIP: &str = "usage: unzip [-l] [-o] [-P PASSWORD] ARCHIVE [FOLDER]   (-l lists, -o replaces files; also for 7z and tar)";
const TAR: &str = "usage: tar -c|-x|-t [-z] -f ARCHIVE [-C FOLDER] [FILE...]";

fn archive_tool(name: &str, args: &[String]) -> Outcome {
    let mut args = args.iter().map(String::as_str);
    let (mut flags, mut names) = (String::new(), Vec::new());
    let (mut archive, mut folder, mut password) = (None, None, None);
    let (usage, allowed) = match name {
        "zip" => (ZIP, "r"),
        "unzip" => (UNZIP, "lodP"),
        _ => (TAR, "cxtzvfC"),
    };
    let mut is_first = true;
    while let Some(arg) = args.next() {
        // As ever, `tar` takes the first ones without a `-`.
        let own = arg.strip_prefix('-').or((name == "tar" && is_first).then_some(arg));
        is_first = false;
        let Some(own) = own else {
            names.push(arg);
            continue;
        };
        if own.is_empty() || own.contains(|c| !allowed.contains(c)) {
            return Err(usage.into());
        }
        for flag in own.chars() {
            match flag {
                'f' => archive = Some(args.next().ok_or(usage)?),
                'P' => password = Some(String::from(args.next().ok_or(usage)?)),
                'C' | 'd' => folder = Some(args.next().ok_or(usage)?),
                _ => flags.push(flag),
            }
        }
    }
    let has = |c| flags.contains(c);
    if name != "tar" {
        if names.is_empty() {
            return Err(usage.into());
        }
        archive = Some(names.remove(0));
        if name == "unzip" && folder.is_none() && !names.is_empty() {
            folder = Some(names.remove(0));
        }
    } else if ['c', 'x', 't'].iter().filter(|c| has(**c)).count() != 1 {
        return Err(usage.into());
    }
    let mut archive = full_path(archive.ok_or(usage)?);
    let progress = Progress::default();
    if name == "zip" || has('c') {
        if name == "zip" && Format::of(&archive).is_none() {
            archive += ".zip";
        }
        if has('z') && Format::of(&archive) != Some(Format::TarGz) {
            return Err("with -z the name must end with .tar.gz or .tgz".into());
        }
        let from = |n: &&str| full_path(&folder.map_or((*n).into(), |f| join(f, n)));
        let from: Vec<String> = names.iter().map(from).collect();
        archives::create(&archive, &from, &progress)?;
        println!("Made {archive}");
        return Ok(());
    }
    let wanted: Vec<String> = names.iter().map(|n| n.trim_end_matches('/').into()).collect();
    if has('l') || has('t') {
        let all = with_password(password, |p| archives::list(&archive, p, &progress))?;
        for e in all.iter().filter(|e| archives::is_wanted(&e.name, &wanted)) {
            let slash = if e.is_folder { "/" } else { "" };
            println!("{:>10}  {}{slash}", e.size, e.name);
        }
        return Ok(());
    }
    let to = full_path(folder.unwrap_or("."));
    // `tar` has always replaced files.
    let replace = has('o') || has('x');
    let count = with_password(password, |p| archives::extract(&archive, p, &to, &wanted, replace, &progress))?;
    println!("Extracted {count} file{} to {to}", if count == 1 { "" } else { "s" });
    Ok(())
}

/// Asks for a password if there is none and it is needed.
fn with_password<T>(known: Option<String>, work: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    match work(known.as_deref().unwrap_or("")) {
        Err(e) if known.is_none() && e.ends_with(archives::NEEDS_PASSWORD) => {
            env::output(b"Password: ");
            work(env::read_secret().ok_or(e)?.trim_end_matches('\n'))
        }
        result => result,
    }
}

/// Tools for text, which read files or what another program writes. Returns the status.
fn text_tool(name: &str, args: &[String]) -> Option<Result<u32, String>> {
    // `-n5` and `-n 5` mean the same.
    let with_number = matches!(name, "head" | "tail");
    let allowed = match name {
        "grep" => "ivnc",
        "wc" => "lwc",
        "sort" => "rnu",
        "head" | "tail" => "n",
        "sleep" => "",
        _ => return None,
    };
    let mut flags = String::new();
    let mut names = Vec::new();
    let mut count = 10;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-').filter(|f| !f.is_empty()) {
            Some(f) if with_number => {
                let f = f.strip_prefix('n').unwrap_or(f);
                let number = if f.is_empty() { args.next().unwrap_or("") } else { f };
                match number.parse() {
                    Ok(n) => count = n,
                    Err(_) => return Some(Err(format!("-n needs a number, not {number:?}"))),
                }
            }
            Some(f) => match f.chars().find(|c| !allowed.contains(*c)) {
                Some(c) => return Some(Err(format!("unknown option -{c}"))),
                None => flags += f,
            },
            None => names.push(arg),
        }
    }
    let has = |c| flags.contains(c);
    Some(match name {
        "grep" => grep(&names, &flags),
        "wc" => wc(&names, &flags),
        "sleep" => match names.first().and_then(|n| n.parse::<f64>().ok()).filter(|n| *n >= 0.0) {
            Some(seconds) => {
                sleep_ms((seconds * 1000.0) as u64);
                Ok(0)
            }
            None => Err("needs a number of seconds".into()),
        },
        "head" => lines(&names, |_, line| {
            if count > 0 {
                output(line.unwrap_or(&[]));
                count -= 1;
            }
            count > 0
        }),
        "tail" => {
            let mut last = alloc::collections::VecDeque::new();
            let done = lines(&names, |_, line| {
                last.extend(line.map(<[u8]>::to_vec));
                if last.len() > count {
                    last.pop_front();
                }
                true
            });
            last.iter().for_each(|l| output(l));
            done
        }
        _ => {
            let mut all: Vec<Vec<u8>> = Vec::new();
            let done = lines(&names, |_, line| {
                all.extend(line.map(<[u8]>::to_vec));
                true
            });
            if let Some(last) = all.last_mut().filter(|l| !l.ends_with(b"\n")) {
                last.push(b'\n');
            }
            let number = |line: &[u8]| {
                let text = core::str::from_utf8(line).unwrap_or("").trim_start();
                let end = text.char_indices().find(|(i, c)| !c.is_ascii_digit() && *c != '.' && !(*i == 0 && *c == '-'));
                text[..end.map_or(text.len(), |(i, _)| i)].parse::<f64>().unwrap_or(0.0)
            };
            match has('n') {
                true => all.sort_by(|a, b| number(a).total_cmp(&number(b)).then_with(|| a.cmp(b))),
                false => all.sort(),
            }
            if has('u') {
                all.dedup();
            }
            if has('r') {
                all.reverse();
            }
            all.iter().for_each(|l| output(l));
            done
        }
    })
}

/// Calls `f` with the name and each line of the files, or of the input if there are none,
/// until it returns `false`. The status is 1 if a file could not be read.
fn lines(names: &[&str], mut f: impl FnMut(&str, Option<&[u8]>) -> bool) -> Result<u32, String> {
    let mut status = 0;
    // Returns what comes after the line where `f` wanted to stop.
    let mut read = |name: &str, next: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>| -> Result<Option<Vec<u8>>, String> {
        let mut rest = Vec::new();
        loop {
            let part = next()?;
            let mut at = 0;
            if let Some(part) = &part {
                // Only what is new can have the end of a line.
                let mut from = rest.len();
                rest.extend_from_slice(part);
                while let Some(end) = rest[from..].iter().position(|b| *b == b'\n') {
                    let end = from + end + 1;
                    if !f(name, Some(&rest[at..end])) {
                        return Ok(Some(rest.split_off(end)));
                    }
                    (at, from) = (end, end);
                }
            }
            rest.drain(..at);
            if part.is_none() {
                return Ok((!rest.is_empty() && !f(name, Some(&rest))).then(Vec::new));
            }
        }
    };
    if names.is_empty() {
        // Who shares this input goes on there.
        read("", &mut || Ok(env::read_input()))?.into_iter().for_each(env::unread_input);
    }
    for name in names {
        let path = full_path(name);
        let mut at = 0;
        let done = read(name, &mut || {
            let part = say(&path, files::read(&path, at))?;
            at += part.len() as u64;
            Ok(Some(part).filter(|p| !p.is_empty()))
        });
        match done {
            Ok(None) => {}
            Ok(Some(_)) => break,
            Err(e) => {
                eprintln!("{e}");
                status = 1;
            }
        }
    }
    Ok(status)
}

/// Lines with a text. The status is 1 if there are none.
fn grep(names: &[&str], flags: &str) -> Result<u32, String> {
    let has = |c| flags.contains(c);
    let (what, names) = names.split_first().ok_or("needs a text to look for")?;
    let small = |text: &str| if has('i') { text.to_lowercase() } else { text.into() };
    let what = small(what);
    let mut found = 0;
    let (mut number, mut file) = (0, String::new());
    let mut counts: Vec<(String, usize)> = names.iter().map(|n| (String::from(*n), 0)).collect();
    if counts.is_empty() {
        counts.push((String::new(), 0));
    }
    let status = lines(names, |name, line| {
        let line = String::from_utf8_lossy(line.unwrap_or(&[]));
        if file != name {
            (number, file) = (0, name.into());
        }
        number += 1;
        if small(line.trim_end_matches('\n')).contains(&*what) == has('v') {
            return true;
        }
        found += 1;
        if let Some(count) = counts.iter_mut().find(|c| c.0 == name) {
            count.1 += 1;
        }
        if !has('c') {
            let mut text = String::new();
            if names.len() > 1 {
                text += &format!("{name}:");
            }
            if has('n') {
                text += &format!("{number}:");
            }
            text += &line;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            output(text.as_bytes());
        }
        true
    })?;
    if has('c') {
        for (name, count) in counts {
            match names.len() > 1 {
                true => println!("{name}:{count}"),
                false => println!("{count}"),
            }
        }
    }
    Ok(if status > 0 { 2 } else { (found == 0) as u32 })
}

/// Counts lines, words and bytes.
fn wc(names: &[&str], flags: &str) -> Result<u32, String> {
    let mut all: Vec<(&str, [usize; 3])> = names.iter().map(|n| (*n, [0; 3])).collect();
    if all.is_empty() {
        all.push(("", [0; 3]));
    }
    let status = lines(names, |name, line| {
        let line = line.unwrap_or(&[]);
        if let Some((_, count)) = all.iter_mut().find(|c| c.0 == name) {
            count[0] += line.ends_with(b"\n") as usize;
            count[1] += line.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).count();
            count[2] += line.len();
        }
        true
    })?;
    for (name, count) in all {
        let wanted = "lwc".chars().zip(count).filter(|(c, _)| flags.is_empty() || flags.contains(*c));
        let numbers: Vec<String> = wanted.map(|(_, n)| format!("{n}")).collect();
        println!("{}", format!("{} {name}", numbers.join(" ")).trim_end());
    }
    Ok(status)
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
        while let Some(part) = env::read_input() {
            output(&part);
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
