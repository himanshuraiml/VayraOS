//! The connection between two devices of one person, apart from the network itself.
//!
//! - **Pairing** happens once. One device shows a code of six digits, the user types it on
//!   the other one. SPAKE2 turns the code into a strong key: somebody in between can try one
//!   code for each attempt, and learns nothing to try others with later. That key protects a
//!   Noise handshake (`XXpsk0`) in which the devices exchange their permanent keys.
//! - **Sessions** use Noise (`IK`) with these permanent keys. A device does not answer
//!   anyone but its partner.
//! - **Beacons** let the devices find each other. Only the partner recognizes them.
//!
//! The protocols come from `snow` and `spake2`; here they are only put together.
#![no_std]

extern crate alloc;

pub mod folder;
pub mod message;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use blake2::digest::consts::U16;
use blake2::digest::{Mac, KeyInit};
use blake2::Blake2sMac;
use rand_core::{CryptoRng, RngCore};
use snow::params::{CipherChoice, DHChoice, HashChoice};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::types::{Cipher, Dh, Hash, Random};
use snow::{Builder, HandshakeState, TransportState};
use spake2::{Ed25519Group, Password, Spake2};
use zeroize::Zeroizing;

/// Used for TCP and for beacons (UDP).
pub const PORT: u16 = 5390;
pub const CODE_DIGITS: usize = 6;
pub const MAX_NAME: usize = 40;
/// Largest content of one encrypted frame.
pub const MAX_CONTENT: usize = 4200;
const TAG: usize = 16;
const MAX_FRAME: usize = MAX_CONTENT + 200;

const PAIRING: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";
const SESSION: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"VayraOS link 1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// The other side does not have the right key or code, or data was changed.
    Refused,
    /// Not what the protocol allows here.
    Invalid,
    /// No random numbers.
    NoRandom,
}

impl From<snow::Error> for LinkError {
    fn from(e: snow::Error) -> Self {
        match e {
            snow::Error::Rng => Self::NoRandom,
            snow::Error::Decrypt | snow::Error::Dh => Self::Refused,
            _ => Self::Invalid,
        }
    }
}

/// Fills a slice with random bytes, or fails.
pub type Source = fn(&mut [u8]) -> Result<(), ()>;

struct FromSource(Source);

impl Random for FromSource {
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), snow::Error> {
        (self.0)(out).map_err(|_| snow::Error::Rng)
    }
}

impl CryptoResolver for FromSource {
    fn resolve_rng(&self) -> Option<Box<dyn Random>> {
        Some(Box::new(FromSource(self.0)))
    }
    fn resolve_dh(&self, c: &DHChoice) -> Option<Box<dyn Dh>> {
        DefaultResolver.resolve_dh(c)
    }
    fn resolve_hash(&self, c: &HashChoice) -> Option<Box<dyn Hash>> {
        DefaultResolver.resolve_hash(c)
    }
    fn resolve_cipher(&self, c: &CipherChoice) -> Option<Box<dyn Cipher>> {
        DefaultResolver.resolve_cipher(c)
    }
}

/// Hands out bytes obtained before, because SPAKE2 cannot deal with a source that fails.
struct Prepared {
    bytes: Zeroizing<[u8; 64]>,
    used: usize,
}

impl Prepared {
    fn new(source: Source) -> Result<Self, LinkError> {
        let mut bytes = Zeroizing::new([0; 64]);
        source(&mut bytes[..]).map_err(|_| LinkError::NoRandom)?;
        Ok(Self { bytes, used: 0 })
    }
}

impl CryptoRng for Prepared {}
impl RngCore for Prepared {
    fn next_u32(&mut self) -> u32 {
        rand_core::impls::next_u32_via_fill(self)
    }
    fn next_u64(&mut self) -> u64 {
        rand_core::impls::next_u64_via_fill(self)
    }
    fn fill_bytes(&mut self, out: &mut [u8]) {
        // SPAKE2 asks for 64 bytes once. More would have to repeat, so stop instead.
        out.copy_from_slice(&self.bytes[self.used..self.used + out.len()]);
        self.used += out.len();
    }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(out);
        Ok(())
    }
}

/// The permanent key of this device.
#[derive(Clone)]
pub struct Identity {
    private: Zeroizing<[u8; 32]>,
    source: Source,
}

impl Identity {
    pub fn new(source: Source) -> Result<Self, LinkError> {
        let mut private = Zeroizing::new([0; 32]);
        source(&mut private[..]).map_err(|_| LinkError::NoRandom)?;
        Ok(Self { private, source })
    }

    pub fn load(private: &[u8], source: Source) -> Option<Self> {
        let private = Zeroizing::new(private.try_into().ok()?);
        Some(Self { private, source })
    }

    /// To be stored where only the system can read it.
    pub fn secret(&self) -> &[u8; 32] {
        &self.private
    }

    pub fn public(&self) -> [u8; 32] {
        let mut dh = DefaultResolver.resolve_dh(&DHChoice::Curve25519).expect("built in");
        dh.set(&self.private[..]);
        dh.pubkey().try_into().expect("32 bytes")
    }

    fn builder<'a>(&self, protocol: &str) -> Builder<'a> {
        let params = protocol.parse().expect("a valid name");
        Builder::with_resolver(params, Box::new(FromSource(self.source)))
    }
}

/// What is known of the other device.
#[derive(Clone, PartialEq, Eq)]
pub struct Partner {
    pub public: [u8; 32],
    /// Known to both, for beacons.
    pub secret: [u8; 32],
    pub name: String,
}

impl Partner {
    pub fn encode(&self) -> Vec<u8> {
        [&self.public[..], &self.secret, self.name.as_bytes()].concat()
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (public, rest) = b.split_first_chunk::<32>()?;
        let (secret, name) = rest.split_first_chunk::<32>()?;
        Some(Self {
            public: *public,
            secret: *secret,
            name: name_from(name)?,
        })
    }
}

/// As much of a name as others accept.
pub fn fitting(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// A name from somebody else, fit to be shown.
fn name_from(b: &[u8]) -> Option<String> {
    let name = core::str::from_utf8(b).ok()?;
    let fine = !name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control);
    fine.then(|| name.into())
}

/// Splits a TCP stream into frames: length (`u16`), then that many bytes.
#[derive(Default)]
pub struct Frames(Vec<u8>);

impl Frames {
    pub fn push(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data);
    }

    pub fn next(&mut self) -> Result<Option<Vec<u8>>, LinkError> {
        let Some((len, rest)) = self.0.split_first_chunk::<2>() else { return Ok(None) };
        let len = u16::from_le_bytes(*len) as usize;
        if len > MAX_FRAME {
            return Err(LinkError::Invalid);
        }
        let Some(frame) = rest.get(..len) else { return Ok(None) };
        let frame = frame.to_vec();
        self.0.drain(..2 + len);
        Ok(Some(frame))
    }
}

fn framed(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u16).to_le_bytes(), data].concat()
}

fn write(noise: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>, LinkError> {
    let mut out = vec![0; payload.len() + 200];
    let n = noise.write_message(payload, &mut out)?;
    Ok(framed(&out[..n]))
}

fn read(noise: &mut HandshakeState, frame: &[u8]) -> Result<Vec<u8>, LinkError> {
    let mut out = vec![0; frame.len()];
    let n = noise.read_message(frame, &mut out)?;
    out.truncate(n);
    Ok(out)
}

/// A new code to show.
pub fn new_code(source: Source) -> Result<String, LinkError> {
    let limit = 10u32.pow(CODE_DIGITS as u32);
    loop {
        let mut b = [0; 4];
        source(&mut b).map_err(|_| LinkError::NoRandom)?;
        let n = u32::from_le_bytes(b);
        // Every code must be equally likely.
        if n < u32::MAX - u32::MAX % limit {
            return Ok(alloc::format!("{:0width$}", n % limit, width = CODE_DIGITS));
        }
    }
}

enum Step {
    /// Waiting for the other half of SPAKE2.
    Code(Spake2<Ed25519Group>),
    Noise(Box<HandshakeState>),
    Over,
}

/// Pairing in progress. Whoever typed the code opens the connection.
pub struct Pairing {
    step: Step,
    me: Identity,
    name: String,
    typed: bool,
    /// Chosen by the device that shows the code.
    secret: Zeroizing<[u8; 32]>,
}

pub enum Paired {
    /// Send this and wait for more.
    Send(Vec<u8>),
    /// Send this, if anything. The connection goes on as a session.
    Done(Vec<u8>, Partner, Session),
}

impl Pairing {
    /// Returns what to send first. An attempt must never be repeated with the same code if
    /// this device chose it.
    pub fn start(me: &Identity, name: &str, code: &str, typed: bool) -> Result<(Self, Vec<u8>), LinkError> {
        let mut rng = Prepared::new(me.source)?;
        let password = Password::new(code);
        let [a, b] = [&b"vayra typed"[..], b"vayra shown"].map(spake2::Identity::new);
        let (state, first) = match typed {
            true => Spake2::<Ed25519Group>::start_a_with_rng(&password, &a, &b, &mut rng),
            false => Spake2::<Ed25519Group>::start_b_with_rng(&password, &a, &b, &mut rng),
        };
        let mut secret = Zeroizing::new([0; 32]);
        (me.source)(&mut secret[..]).map_err(|_| LinkError::NoRandom)?;
        let pairing = Self {
            step: Step::Code(state),
            me: me.clone(),
            name: fitting(name).into(),
            typed,
            secret,
        };
        Ok((pairing, framed(&first)))
    }

    /// Whether this device showed the code.
    pub fn shows(&self) -> bool {
        !self.typed
    }

    /// Any error ends the attempt.
    pub fn receive(&mut self, frame: &[u8]) -> Result<Paired, LinkError> {
        match core::mem::replace(&mut self.step, Step::Over) {
            Step::Code(state) => {
                let key = Zeroizing::new(state.finish(frame).map_err(|_| LinkError::Invalid)?);
                let key: &[u8; 32] = key[..].try_into().map_err(|_| LinkError::Invalid)?;
                let builder = self
                    .me
                    .builder(PAIRING)
                    .prologue(PROLOGUE)?
                    .local_private_key(&self.me.private[..])?
                    .psk(0, key)?;
                let mut noise = match self.typed {
                    true => builder.build_initiator()?,
                    false => builder.build_responder()?,
                };
                let out = if self.typed { write(&mut noise, &[])? } else { Vec::new() };
                self.step = Step::Noise(Box::new(noise));
                Ok(Paired::Send(out))
            }
            Step::Noise(mut noise) => {
                let payload = read(&mut noise, frame)?;
                if noise.is_handshake_finished() {
                    // The device that showed the code has everything now.
                    return self.done(*noise, &payload, *self.secret, Vec::new());
                }
                if !self.typed {
                    let mine = [&self.secret[..], self.name.as_bytes()].concat();
                    let out = write(&mut noise, &mine)?;
                    self.step = Step::Noise(noise);
                    return Ok(Paired::Send(out));
                }
                let (secret, name) = payload.split_first_chunk::<32>().ok_or(LinkError::Invalid)?;
                let out = write(&mut noise, self.name.as_bytes())?;
                self.done(*noise, name, *secret, out)
            }
            Step::Over => Err(LinkError::Invalid),
        }
    }

    fn done(&self, noise: HandshakeState, name: &[u8], secret: [u8; 32], out: Vec<u8>) -> Result<Paired, LinkError> {
        let public = noise.get_remote_static().and_then(|k| k.try_into().ok());
        let partner = Partner {
            public: public.ok_or(LinkError::Invalid)?,
            secret,
            name: name_from(name).ok_or(LinkError::Invalid)?,
        };
        if partner.public == self.me.public() {
            return Err(LinkError::Invalid);
        }
        Ok(Paired::Done(out, partner, Session(noise.into_transport_mode()?)))
    }
}

/// Opening a session with the partner.
pub struct Opening(HandshakeState);

impl Opening {
    /// From the device that opened the connection. Returns what to send first.
    pub fn connect(me: &Identity, partner: &Partner) -> Result<(Self, Vec<u8>), LinkError> {
        let mut noise = me
            .builder(SESSION)
            .prologue(PROLOGUE)?
            .local_private_key(&me.private[..])?
            .remote_public_key(&partner.public)?
            .build_initiator()?;
        let first = write(&mut noise, &[])?;
        Ok((Self(noise), first))
    }

    /// The answer of the partner.
    pub fn finish(mut self, frame: &[u8]) -> Result<Session, LinkError> {
        read(&mut self.0, frame)?;
        Ok(Session(self.0.into_transport_mode()?))
    }

    /// On the device that was called, with the first frame. Returns what to answer.
    ///
    /// The caller may be somebody who repeats what the partner once sent. So the session
    /// counts only after the first frame in it could be opened.
    pub fn accept(me: &Identity, partner: &Partner, frame: &[u8]) -> Result<(Session, Vec<u8>), LinkError> {
        let mut noise = me
            .builder(SESSION)
            .prologue(PROLOGUE)?
            .local_private_key(&me.private[..])?
            .build_responder()?;
        read(&mut noise, frame)?;
        if noise.get_remote_static() != Some(&partner.public[..]) {
            return Err(LinkError::Refused);
        }
        let answer = write(&mut noise, &[])?;
        Ok((Session(noise.into_transport_mode()?), answer))
    }
}

/// An encrypted connection. Frames must be opened in the order they were sealed.
pub struct Session(TransportState);

impl Session {
    /// Returns a frame to send.
    pub fn seal(&mut self, content: &[u8]) -> Result<Vec<u8>, LinkError> {
        if content.len() > MAX_CONTENT {
            return Err(LinkError::Invalid);
        }
        let mut out = vec![0; content.len() + TAG];
        let n = self.0.write_message(content, &mut out)?;
        Ok(framed(&out[..n]))
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, LinkError> {
        let mut out = vec![0; frame.len()];
        let n = self.0.read_message(frame, &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

/// Sent to everyone in the network.
#[derive(Debug, PartialEq, Eq)]
pub enum Beacon {
    /// "I am showing a code", with the name.
    Pairing(String),
    /// "I am here", for the partner.
    Here { nonce: [u8; 16], tag: [u8; 16] },
}

const BEACON: &[u8] = b"VayraOS1";

fn beacon_tag(sender: &[u8; 32], secret: &[u8; 32], nonce: &[u8; 16]) -> Blake2sMac<U16> {
    let mac = <Blake2sMac<U16> as KeyInit>::new_from_slice(secret).expect("32 bytes fit");
    // With the sender, so that nobody can send a device its own beacon back.
    mac.chain_update(BEACON).chain_update(sender).chain_update(nonce)
}

impl Beacon {
    pub fn here(me: &Identity, partner: &Partner) -> Result<Self, LinkError> {
        let mut nonce = [0; 16];
        (me.source)(&mut nonce).map_err(|_| LinkError::NoRandom)?;
        let tag = beacon_tag(&me.public(), &partner.secret, &nonce).finalize().into_bytes().into();
        Ok(Self::Here { nonce, tag })
    }

    pub fn is_from(&self, partner: &Partner) -> bool {
        match self {
            Self::Here { nonce, tag } => {
                beacon_tag(&partner.public, &partner.secret, nonce).verify_slice(tag).is_ok()
            }
            Self::Pairing(_) => false,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Pairing(name) => [BEACON, b"P", name.as_bytes()].concat(),
            Self::Here { nonce, tag } => [BEACON, b"H", nonce, tag].concat(),
        }
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (kind, rest) = b.strip_prefix(BEACON)?.split_first()?;
        match kind {
            b'P' => name_from(rest).map(Self::Pairing),
            b'H' if rest.len() == 32 => Some(Self::Here {
                nonce: rest[..16].try_into().ok()?,
                tag: rest[16..].try_into().ok()?,
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
