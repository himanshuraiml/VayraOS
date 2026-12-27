//! Which files a program may use.

use alloc::string::String;
use alloc::vec::Vec;

/// Access to a file, or to a folder with everything in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub path: String,
    pub write: bool,
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|p| !p.is_empty())
}

/// `None`: no access; `Some(true)`: may also change it. The most specific grant decides,
/// so a folder can be read only inside one that is not.
pub fn allowed(grants: &[Grant], path: &str) -> Option<bool> {
    if parts(path).any(|p| p == "." || p == "..") {
        return None; // Not used by the filesystem either.
    }
    grants
        .iter()
        .filter(|g| {
            let mut inside = parts(path);
            parts(&g.path).all(|p| inside.next() == Some(p))
        })
        .max_by_key(|g| (parts(&g.path).count(), !g.write))
        .map(|g| g.write)
}

/// The form in messages: `r` or `w`, path, zero byte; and so on.
pub fn encode(grants: &[Grant]) -> Vec<u8> {
    let mut b = Vec::new();
    for g in grants {
        b.push(if g.write { b'w' } else { b'r' });
        b.extend_from_slice(g.path.as_bytes());
        b.push(0);
    }
    b
}

pub fn decode(b: &[u8]) -> Option<Vec<Grant>> {
    let text = core::str::from_utf8(b).ok()?;
    text.split_terminator('\0')
        .map(|g| {
            let write = g.starts_with('w');
            let path = g.strip_prefix(['w', 'r'])?;
            path.starts_with('/').then(|| Grant { path: path.into(), write })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants(text: &str) -> Vec<Grant> {
        decode(text.replace(' ', "\0").as_bytes()).unwrap()
    }

    #[test]
    fn only_what_was_granted() {
        let g = grants("w/Documents r/System/settings");
        for path in ["/Documents", "/Documents/a/b", "//Documents//a", "/Documents/"] {
            assert_eq!(allowed(&g, path), Some(true), "{path}");
        }
        assert_eq!(allowed(&g, "/System/settings"), Some(false));
        let outside = ["/", "", "/System", "/Documents2", "/documents", "/Doc",
            "/Documents/../System/x", "/Documents/./x", "/System/settings2"];
        for path in outside {
            assert_eq!(allowed(&g, path), None, "{path}");
        }
        assert_eq!(allowed(&[], "/"), None);
    }

    #[test]
    fn the_most_specific_grant_decides() {
        for g in ["w/ r/System", "r/System w/", "w/ r/System w/System"] {
            let g = grants(g);
            assert_eq!(allowed(&g, "/a/System"), Some(true));
            assert_eq!(allowed(&g, "/"), Some(true));
            assert_eq!(allowed(&g, "/System/settings"), Some(false));
            assert_eq!(allowed(&g, "//System"), Some(false));
        }
    }

    #[test]
    fn messages_keep_their_meaning() {
        let g = grants("w/Documents r/a");
        assert_eq!(decode(&encode(&g)).unwrap(), g);
        assert_eq!(decode(b""), Some(Vec::new()));
        for bad in [&b"x/a\0"[..], b"wa\0", b"\0", b"w/\xFF\0"] {
            assert_eq!(decode(bad), None);
        }
    }
}
