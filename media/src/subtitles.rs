//! Subtitles in files of their own next to a film: `.srt` and `.vtt`.

use alloc::string::String;
use alloc::vec::Vec;

const MAX_LINES: usize = 50_000;
/// Of one text.
const MAX_TEXT: usize = 500;

/// One text and when it is shown, in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Subtitle {
    pub from: u64,
    pub to: u64,
    pub text: String,
}

/// `01:02:03,456`, also with a point and without hours.
fn time(text: &str) -> Option<u64> {
    let (rest, ms) = text.trim().split_once([',', '.'])?;
    let ms: u64 = ms.get(..3)?.parse().ok()?;
    let mut seconds = 0u64;
    for part in rest.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(part.trim().parse::<u32>().ok()? as u64)?;
    }
    seconds.checked_mul(1000)?.checked_add(ms)
}

/// Without what says how it looks, such as `<i>` and `{\an8}`.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut inside = None;
    for c in line.chars() {
        match (inside, c) {
            (None, '<') => inside = Some('>'),
            (None, '{') => inside = Some('}'),
            (Some(end), c) if c == end => inside = None,
            (None, c) if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ").replace("&amp;", "&").trim().into()
}

/// Ordered by when they begin. What cannot be understood is left out.
pub fn subtitles(file: &str) -> Vec<Subtitle> {
    let mut all: Vec<Subtitle> = Vec::new();
    let mut is_text = false;
    for line in file.trim_start_matches('\u{FEFF}').lines().take(MAX_LINES * 8) {
        if let Some((from, to)) = line.split_once("-->") {
            // More may follow after the second one.
            let to = to.split_whitespace().next().and_then(time);
            is_text = false;
            if let (Some(from), Some(to), true) = (time(from), to, all.len() < MAX_LINES) {
                all.push(Subtitle { from, to, text: String::new() });
                is_text = true;
            }
        } else if line.trim().is_empty() {
            is_text = false;
        } else if let Some(last) = all.last_mut().filter(|_| is_text) {
            let line = plain(line);
            if !line.is_empty() && last.text.len() + line.len() < MAX_TEXT {
                if !last.text.is_empty() {
                    last.text.push('\n');
                }
                last.text += &line;
            }
        }
    }
    all.retain(|s| !s.text.is_empty() && s.to > s.from);
    all.sort_by_key(|s| s.from);
    all
}

/// The one to show now.
pub fn at(all: &[Subtitle], ms: u64) -> Option<&Subtitle> {
    let after = all.partition_point(|s| s.from <= ms);
    all[after.saturating_sub(4)..after].iter().rev().find(|s| ms < s.to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds_are_read() {
        let srt = "\u{FEFF}1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Hello</i> &amp; bye\r\nsecond line\r\n\r\n2\r\n01:00:00,000 --> 01:00:01,000\r\n{\\an8}Later\r\n";
        let all = subtitles(srt);
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].from, all[0].to, &all[0].text[..]), (1000, 2500, "Hello & bye\nsecond line"));
        assert_eq!((all[1].from, &all[1].text[..]), (3_600_000, "Later"));
        let all = subtitles("WEBVTT\n\nNOTE nothing\n\nname\n00:05.000 --> 00:06.000 align:start\n<c.red>Five\n\n00:04.000 --> 00:04.500\nFour");
        assert_eq!(all.iter().map(|s| &s.text[..]).collect::<Vec<_>>(), ["Four", "Five"]);
        assert_eq!([3999, 4000, 4499, 4500, 5999, 6000].map(|t| at(&all, t).map(|s| s.from)), [None, Some(4000), Some(4000), None, Some(5000), None]);
    }

    #[test]
    fn nonsense_gives_nothing() {
        for text in ["", "-->", "a --> b\ntext", "99999999999:00:00,000 --> 1,000\nx", "00:00:02,000 --> 00:00:01,000\nx", "00:01,0\u{e9}0 --> 00:02,000\nx"] {
            assert_eq!(subtitles(text), [], "{text}");
        }
    }
}
