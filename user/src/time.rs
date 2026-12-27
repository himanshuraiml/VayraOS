//! Calendar dates for people.

use alloc::format;
use alloc::string::String;

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01 first
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Offsets from UTC that are in use, in minutes.
pub const ZONES: [i32; 38] = [
    -720, -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60, 0, 60, 120,
    180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 600, 630, 660, 720, 765,
    780, 840,
];

/// `UTC+5:30`
pub fn zone(offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    format!("UTC{sign}{}:{:02}", offset.abs() / 60, offset.abs() % 60)
}

/// Seconds since 1970 as a clock shows them `offset` minutes from UTC.
pub fn local(offset: i32) -> u64 {
    crate::unix_time().saturating_add_signed(offset as i64 * 60)
}

/// `Sun 27 Dec 2026`
pub fn date(unix: u64) -> String {
    let days = unix / 86_400;
    // Counts from 1 March of the year 0, so leap days come last in a year.
    let z = days + 719_468;
    let era = z / 146_097;
    let of_era = z % 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let m = (5 * of_year + 2) / 153;
    let day = of_year - (153 * m + 2) / 5 + 1;
    let month = (m + 2) % 12;
    let year = year + era * 400 + (month < 2) as u64;
    format!("{} {day} {} {year}", DAYS[(days % 7) as usize], MONTHS[month as usize])
}

/// `09:05`
pub fn clock(unix: u64) -> String {
    format!("{:02}:{:02}", unix / 3600 % 24, unix / 60 % 60)
}
