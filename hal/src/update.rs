//! Signed system update manifest format.
//!
//! Layout (all integers little-endian):
//! - `magic` (8 bytes): `"VAYRAUPD"`
//! - `format` (`u32`): `1`
//! - `arch` (`u32`): processor architecture (`ARCH_X86_64 = 1`, `ARCH_AARCH64 = 2`)
//! - `number` (`u64`): monotonic release number; higher is newer
//! - `image_len` (`u64`): exact byte length of the system image (must be > 0)
//! - `image_sha256` (32 bytes): SHA-256 digest of the system image
//! - `version_len` (`u8`): 1..=32
//! - `version` (`version_len` bytes): printable ASCII (0x20..=0x7E)
//! - `notes_len` (`u16`): 0..=8192
//! - `notes` (`notes_len` bytes): valid UTF-8
//! - `signature` (64 bytes): Ed25519 signature over `DOMAIN || body`
//!
//! Decoding is strict: no trailing bytes, exact lengths, and valid text fields.

use alloc::string::String;
use alloc::vec::Vec;

use crate::http::Url;

pub const MAGIC: [u8; 8] = *b"VAYRAUPD";
pub const VERSION: u32 = 1;
pub const ARCH_X86_64: u32 = 1;
pub const ARCH_AARCH64: u32 = 2;
pub const MAX_VERSION_LEN: usize = 32;
pub const MAX_NOTES_LEN: usize = 8 * 1024;
pub const SHA256_LEN: usize = 32;
pub const SIGNATURE_LEN: usize = 64;
/// Prefix prepended to the manifest bytes before signing or verifying.
pub const DOMAIN: &[u8] = b"VayraOS update manifest v1\0";

/// Bytes before `version_len`: magic(8) + format(4) + arch(4) + number(8) + image_len(8) + sha256(32).
const FIXED_LEN: usize = 8 + 4 + 4 + 8 + 8 + SHA256_LEN;
/// Smallest valid manifest (1-byte version, empty notes).
pub const MIN_MANIFEST_LEN: usize = FIXED_LEN + 1 + 1 + 2 + SIGNATURE_LEN;
/// Largest valid manifest.
pub const MAX_MANIFEST_LEN: usize = FIXED_LEN + 1 + MAX_VERSION_LEN + 2 + MAX_NOTES_LEN + SIGNATURE_LEN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub arch: u32,
    pub number: u64,
    pub image_len: u64,
    pub image_sha256: [u8; SHA256_LEN],
    pub version: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded<'a> {
    pub manifest: Manifest,
    /// Exact serialized bytes covered by `signature` (excluding `DOMAIN`).
    pub body: &'a [u8],
    pub signature: [u8; SIGNATURE_LEN],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooShort,
    TooLong,
    BadMagic,
    BadFormat,
    BadImageLen,
    BadVersion,
    BadNotes,
    TrailingBytes,
}

impl Error {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooShort => "manifest is too short",
            Self::TooLong => "manifest is too large",
            Self::BadMagic => "manifest magic is wrong",
            Self::BadFormat => "manifest format version is not supported",
            Self::BadImageLen => "manifest image length is invalid",
            Self::BadVersion => "manifest version text is invalid",
            Self::BadNotes => "manifest release notes are invalid",
            Self::TrailingBytes => "manifest has trailing bytes",
        }
    }
}

/// Whether `text` is a valid version string: 1..=32 printable ASCII bytes.
pub fn is_valid_version(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=MAX_VERSION_LEN).contains(&bytes.len()) && bytes.iter().all(|b| (0x20..=0x7E).contains(b))
}

/// Whether `text` is safe to place in an update download URL: 1..=32 bytes of ASCII
/// letters, digits, `.`, `-`, or `_`.
pub fn is_safe_version(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=MAX_VERSION_LEN).contains(&bytes.len())
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Whether a redirect target from `base` may be followed: never downgrades HTTPS to HTTP,
/// allows HTTP only when `base` itself uses HTTP, and stays on `base`'s host and port
/// (or GitHub's HTTPS release asset hosts when `base` is `github.com`).
pub fn redirect_allowed(base: &Url, next: &Url) -> bool {
    if !next.secure && base.secure {
        return false;
    }
    if next.host == base.host && next.port == base.port {
        return true;
    }
    base.secure
        && base.host == "github.com"
        && next.secure
        && next.port == 443
        && next.host.ends_with(".githubusercontent.com")
}

/// Encodes the unsigned body that precedes the Ed25519 signature.
pub fn encode_body(m: &Manifest) -> Result<Vec<u8>, Error> {
    if m.image_len == 0 {
        return Err(Error::BadImageLen);
    }
    if !is_valid_version(&m.version) {
        return Err(Error::BadVersion);
    }
    if m.notes.len() > MAX_NOTES_LEN {
        return Err(Error::BadNotes);
    }
    let total = FIXED_LEN + 1 + m.version.len() + 2 + m.notes.len();
    let mut out = Vec::new();
    out.try_reserve_exact(total).map_err(|_| Error::TooLong)?;
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&m.arch.to_le_bytes());
    out.extend_from_slice(&m.number.to_le_bytes());
    out.extend_from_slice(&m.image_len.to_le_bytes());
    out.extend_from_slice(&m.image_sha256);
    out.push(m.version.len() as u8);
    out.extend_from_slice(m.version.as_bytes());
    out.extend_from_slice(&(m.notes.len() as u16).to_le_bytes());
    out.extend_from_slice(m.notes.as_bytes());
    Ok(out)
}

/// Builds the domain-separated message passed to Ed25519 signing/verification.
pub fn signed_message(body: &[u8]) -> Option<Vec<u8>> {
    let mut msg = Vec::new();
    msg.try_reserve_exact(DOMAIN.len().checked_add(body.len())?).ok()?;
    msg.extend_from_slice(DOMAIN);
    msg.extend_from_slice(body);
    Some(msg)
}

/// Encodes a complete manifest with its signature appended.
pub fn encode_signed(m: &Manifest, signature: &[u8; SIGNATURE_LEN]) -> Result<Vec<u8>, Error> {
    let mut out = encode_body(m)?;
    out.try_reserve_exact(SIGNATURE_LEN).map_err(|_| Error::TooLong)?;
    out.extend_from_slice(signature);
    Ok(out)
}

/// Strictly decodes a signed manifest without verifying its cryptographic signature.
pub fn decode(raw: &[u8]) -> Result<Decoded<'_>, Error> {
    if raw.len() > MAX_MANIFEST_LEN {
        return Err(Error::TooLong);
    }
    if raw.len() < MIN_MANIFEST_LEN {
        return Err(Error::TooShort);
    }
    let body_len = raw.len() - SIGNATURE_LEN;
    let (body, sig_bytes) = raw.split_at(body_len);
    let signature: [u8; SIGNATURE_LEN] = sig_bytes.try_into().map_err(|_| Error::TooShort)?;

    if body.get(..8) != Some(&MAGIC) {
        return Err(Error::BadMagic);
    }
    let u32_at = |at: usize| -> Result<u32, Error> {
        let bytes = body.get(at..at + 4).ok_or(Error::TooShort)?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    };
    let u64_at = |at: usize| -> Result<u64, Error> {
        let bytes = body.get(at..at + 8).ok_or(Error::TooShort)?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
    };
    if u32_at(8)? != VERSION {
        return Err(Error::BadFormat);
    }
    let arch = u32_at(12)?;
    let number = u64_at(16)?;
    let image_len = u64_at(24)?;
    if image_len == 0 {
        return Err(Error::BadImageLen);
    }
    let image_sha256: [u8; SHA256_LEN] = body
        .get(32..FIXED_LEN)
        .ok_or(Error::TooShort)?
        .try_into()
        .expect("32 bytes");

    let mut at = FIXED_LEN;
    let ver_len = *body.get(at).ok_or(Error::TooShort)? as usize;
    at += 1;
    if ver_len == 0 || ver_len > MAX_VERSION_LEN {
        return Err(Error::BadVersion);
    }
    let ver_end = at.checked_add(ver_len).ok_or(Error::TooShort)?;
    let ver_bytes = body.get(at..ver_end).ok_or(Error::TooShort)?;
    let version = core::str::from_utf8(ver_bytes).map_err(|_| Error::BadVersion)?;
    if !is_valid_version(version) {
        return Err(Error::BadVersion);
    }
    at = ver_end;

    let notes_hdr_end = at.checked_add(2).ok_or(Error::TooShort)?;
    let notes_len_bytes = body.get(at..notes_hdr_end).ok_or(Error::TooShort)?;
    let notes_len = u16::from_le_bytes(notes_len_bytes.try_into().expect("2 bytes")) as usize;
    at = notes_hdr_end;
    if notes_len > MAX_NOTES_LEN {
        return Err(Error::BadNotes);
    }
    let notes_end = at.checked_add(notes_len).ok_or(Error::TooShort)?;
    let notes_bytes = body.get(at..notes_end).ok_or(Error::BadNotes)?;
    let notes = core::str::from_utf8(notes_bytes).map_err(|_| Error::BadNotes)?;
    if notes_end != body.len() {
        return Err(Error::TrailingBytes);
    }

    Ok(Decoded {
        manifest: Manifest {
            arch,
            number,
            image_len,
            image_sha256,
            version: String::from(version),
            notes: String::from(notes),
        },
        body,
        signature,
    })
}

/// Parses a 64-character hexadecimal Ed25519 public key.
pub fn parse_hex_key(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut key = [0u8; 32];
    for (i, slot) in key.iter_mut().enumerate() {
        *slot = (nibble(bytes[i * 2])? << 4) | nibble(bytes[i * 2 + 1])?;
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest {
            arch: ARCH_X86_64,
            number: 42,
            image_len: 123_456,
            image_sha256: [0xAB; SHA256_LEN],
            version: String::from("0.2.0"),
            notes: String::from("Bug fixes and improvements."),
        }
    }

    #[test]
    fn round_trips_strictly() {
        let m = sample();
        let sig = [0xCD; SIGNATURE_LEN];
        let raw = encode_signed(&m, &sig).unwrap();
        let d = decode(&raw).unwrap();
        assert_eq!(d.manifest, m);
        assert_eq!(d.signature, sig);
        assert_eq!(d.body, &raw[..raw.len() - SIGNATURE_LEN]);
        let msg = signed_message(d.body).unwrap();
        assert!(msg.starts_with(DOMAIN));
        assert_eq!(&msg[DOMAIN.len()..], d.body);
    }

    #[test]
    fn accepts_max_sizes_and_utf8_notes() {
        let m = Manifest {
            version: "v".repeat(MAX_VERSION_LEN),
            notes: "a".repeat(MAX_NOTES_LEN),
            ..sample()
        };
        let raw = encode_signed(&m, &[1; SIGNATURE_LEN]).unwrap();
        assert_eq!(raw.len(), MAX_MANIFEST_LEN);
        assert_eq!(decode(&raw).unwrap().manifest, m);

        let unicode = Manifest { notes: String::from("नमस्ते é"), ..sample() };
        let raw = encode_signed(&unicode, &[2; SIGNATURE_LEN]).unwrap();
        assert_eq!(decode(&raw).unwrap().manifest, unicode);
    }

    #[test]
    fn rejects_malformed_and_trailing_bytes() {
        let sig = [0x11; SIGNATURE_LEN];
        let raw = encode_signed(&sample(), &sig).unwrap();
        assert_eq!(decode(&raw[..raw.len() - 1]), Err(Error::BadNotes));
        assert_eq!(decode(&raw[..MIN_MANIFEST_LEN - 1]), Err(Error::TooShort));

        let mut trailing = raw.clone();
        trailing.push(0);
        assert_eq!(decode(&trailing), Err(Error::TrailingBytes));

        let mut too_long = vec![0u8; MAX_MANIFEST_LEN + 1];
        assert_eq!(decode(&too_long), Err(Error::TooLong));
        too_long.truncate(MAX_MANIFEST_LEN);
        assert_eq!(decode(&too_long), Err(Error::BadMagic));

        let mut bad_magic = raw.clone();
        bad_magic[0] ^= 1;
        assert_eq!(decode(&bad_magic), Err(Error::BadMagic));

        let mut bad_format = raw.clone();
        bad_format[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(decode(&bad_format), Err(Error::BadFormat));

        let mut zero_len = raw.clone();
        zero_len[24..32].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(decode(&zero_len), Err(Error::BadImageLen));

        // Non-printable version byte.
        let mut bad_ver = raw.clone();
        bad_ver[FIXED_LEN + 1] = b'\n';
        assert_eq!(decode(&bad_ver), Err(Error::BadVersion));

        // Empty or overlong version.
        assert_eq!(encode_body(&Manifest { version: String::new(), ..sample() }), Err(Error::BadVersion));
        assert_eq!(encode_body(&Manifest { version: "x".repeat(MAX_VERSION_LEN + 1), ..sample() }), Err(Error::BadVersion));

        // Overlong notes.
        assert_eq!(encode_body(&Manifest { notes: "x".repeat(MAX_NOTES_LEN + 1), ..sample() }), Err(Error::BadNotes));

        // Invalid UTF-8 in notes.
        let mut bad_notes = encode_signed(&Manifest { notes: String::from("ab"), ..sample() }, &sig).unwrap();
        let at = bad_notes.len() - SIGNATURE_LEN - 1;
        bad_notes[at] = 0xFF;
        assert_eq!(decode(&bad_notes), Err(Error::BadNotes));
    }

    #[test]
    fn parses_hex_keys_strictly() {
        let hex = "00112233445566778899aabbccddeeff00112233445566778899AABBCCDDEEFF";
        let key = parse_hex_key(hex).unwrap();
        assert_eq!(&key[..4], &[0x00, 0x11, 0x22, 0x33]);
        assert_eq!(&key[28..], &[0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(parse_hex_key(""), None);
        assert_eq!(parse_hex_key(&hex[..63]), None);
        assert_eq!(parse_hex_key(&format!("{hex}00")), None);
        assert_eq!(parse_hex_key(&hex.replace('a', "g")), None);
    }

    #[test]
    fn checks_url_versions_and_redirects() {
        for good in ["0.2.0", "1.0-rc_1", "v2026.12.30"] {
            assert!(is_safe_version(good), "{good}");
        }
        assert!(is_safe_version(&"a".repeat(MAX_VERSION_LEN)));
        for bad in ["", "a/b", "0.2.0?x=1", "0.2.0#f", "0.2.0 beta", "a\\b", "0.2.0%2f", "v\n"] {
            assert!(!is_safe_version(bad), "{bad}");
        }
        assert!(!is_safe_version(&"a".repeat(MAX_VERSION_LEN + 1)));

        let gh = Url::parse("https://github.com/himanshuraiml/VayraOS/releases").unwrap();
        let asset = Url::parse("https://release-assets.githubusercontent.com/file").unwrap();
        let objects = Url::parse("https://objects.githubusercontent.com/file").unwrap();
        let gh_plain = Url::parse("http://github.com/himanshuraiml/VayraOS/releases").unwrap();
        let asset_plain = Url::parse("http://objects.githubusercontent.com/file").unwrap();
        let evil = Url::parse("https://evilgithubusercontent.com/file").unwrap();
        let other = Url::parse("https://other.example/file").unwrap();
        assert!(redirect_allowed(&gh, &Url::parse("https://github.com/download/v2").unwrap()));
        assert!(redirect_allowed(&gh, &asset));
        assert!(redirect_allowed(&gh, &objects));
        assert!(!redirect_allowed(&gh, &gh_plain));
        assert!(!redirect_allowed(&gh, &asset_plain));
        assert!(!redirect_allowed(&gh, &evil));
        assert!(!redirect_allowed(&gh, &other));

        let local = Url::parse("http://10.0.2.2:8080").unwrap();
        assert!(redirect_allowed(&local, &Url::parse("http://10.0.2.2:8080/alt").unwrap()));
        assert!(!redirect_allowed(&local, &Url::parse("http://10.0.2.2:8081/alt").unwrap()));
        assert!(!redirect_allowed(&local, &Url::parse("http://other.example:8080/alt").unwrap()));
        let local_https = Url::parse("https://10.0.2.2:8443").unwrap();
        assert!(!redirect_allowed(&local_https, &Url::parse("http://10.0.2.2:8443/alt").unwrap()));
    }
}
