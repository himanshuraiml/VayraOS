//! `link`: the link to the user's other device, from the command line. Files uses it, too.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::{file_name, full_path};
use vayra_user::link::{self, request};
use vayra_user::*;

entry!(main);

const USAGE: &str = "Sutra Link connects your phone and your laptop.\nusage: link [show | stop | enter CODE [ADDRESS] | send FILE|FOLDER... | clipboard on|off | forget]";

fn main(_: u64) -> u32 {
    let args: Vec<&str> = env::args().iter().skip(1).map(String::as_str).collect();
    match run(&args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("link: {e}");
            1
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    match args {
        [] => print_state(link::state()?),
        ["show"] => {
            link::tell(request::SHOW, &[])?;
            println!("Enter this code on the other device: {}", link::state()?.code);
        }
        ["stop"] => link::tell(request::STOP, &[])?,
        ["enter", code, address @ ..] if address.len() < 2 => {
            let address = match address.first() {
                Some(a) => link::address(a).ok_or(USAGE)?,
                None => match link::state()?.found[..] {
                    [(address, _)] => address,
                    [] => return Err("no device nearby shows a code".into()),
                    _ => return Err("several devices show a code; add the address".into()),
                },
            };
            link::tell(request::ENTER, &[&address, code.as_bytes()].concat())?;
            loop {
                sleep_ms(100);
                let state = link::state()?;
                if !state.pairing {
                    println!("{}", state.message);
                    return Ok(());
                }
            }
        }
        ["send", files @ ..] if !files.is_empty() => {
            for f in files {
                link::send(&full_path(f), || println!("The connection was lost. Waiting for it ..."))?;
                println!("Sent {}", file_name(f));
            }
        }
        ["clipboard", on @ ("on" | "off")] => {
            link::tell(request::SHARE_CLIPBOARD, &[(*on == "on") as u8])?
        }
        ["forget"] => link::tell(request::FORGET, &[])?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn print_state(s: link::State) {
    if !s.trouble.is_empty() {
        println!("Not available: {}", s.trouble);
    } else if s.partner.is_empty() {
        println!("Not paired");
    } else {
        println!("{} {}", if s.connected { "Connected to" } else { "Looking for" }, s.partner);
        println!("Shared clipboard: {}", if s.clipboard { "on" } else { "off" });
    }
    if !s.code.is_empty() {
        println!("Code: {}", s.code);
    }
    for ([a, b, c, d], name) in s.found {
        println!("Nearby: {name} ({a}.{b}.{c}.{d})");
    }
    if !s.message.is_empty() {
        println!("{}", s.message);
    }
}
