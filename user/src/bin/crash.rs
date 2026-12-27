//! Deliberately breaks the rules, to show that only this program dies.
#![no_std]
#![no_main]

use vayra_user::{entry, println};

entry!(main);

fn main(_arg: u64) -> u32 {
    println!("[crash] trying to overwrite kernel memory...");
    unsafe { (0x4040_0000 as *mut u64).write_volatile(0) };
    println!("[crash] BUG: the kernel let me do it!");
    1
}
