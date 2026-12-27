#![no_std]
#![no_main]

use vayra_user::{entry, pid, println, sleep_ms};

entry!(main);

fn main(_arg: u64) -> u32 {
    println!("[hello] running as an isolated user process, pid {}", pid());
    sleep_ms(100);
    println!("[hello] slept 100 ms while others ran; goodbye");
    0
}
