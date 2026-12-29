//! Encrypted connections. The protocol, the certificate checks and the cryptography come
//! from rustls, webpki and ring; this file only moves bytes between them and `net.rs`.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::time::Duration;

use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ClientConfig, RootCertStore};

use crate::net::Stream;
use crate::{Cap, Received, SysError, Wait, MAX_MESSAGE};

const TIMEOUT_MS: u64 = 30_000;

/// For the crates that need random numbers (see `user/getrandom`).
#[no_mangle]
fn vayra_random(out: &mut [u8]) -> bool {
    crate::random(out).is_ok()
}

#[derive(Debug)]
struct Clock;

impl TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(crate::unix_time())))
    }
}

/// Whom to trust: the authorities that Mozilla trusts, or only `authority` (DER) if given.
pub fn config(authority: Option<&[u8]>) -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    match authority {
        None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        Some(der) => roots
            .add(CertificateDer::from(der))
            .map_err(|e| alloc::format!("not a usable certificate: {e}"))?,
    }
    // Deprecated only for lacking post-quantum key exchange; the alternative needs an OS.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_details(provider, Arc::new(Clock))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(builder.with_root_certificates(roots).with_no_client_auth()))
}

pub struct Secure {
    tls: UnbufferedClientConnection,
    stream: Stream,
    /// Received, not yet decrypted.
    incoming: Vec<u8>,
    /// Content that arrived while something was sent.
    early: Vec<u8>,
    /// The other side said that nothing more will come.
    ended: bool,
}

/// What [`Secure::advance`] is waiting for.
enum Need {
    Input,
    /// The handshake is over: data can be sent.
    Nothing,
}

impl Secure {
    /// Returns once the other side has proven to be `host`.
    pub fn connect(stream: Stream, host: &str, config: Arc<ClientConfig>) -> Result<Self, String> {
        let name = ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
        let tls = UnbufferedClientConnection::new(config, name).map_err(|e| e.to_string())?;
        let mut s = Self {
            tls,
            stream,
            incoming: Vec::new(),
            early: Vec::new(),
            ended: false,
        };
        let mut early = Vec::new();
        while matches!(s.advance(&[], &mut early)?, Need::Input) {
            s.more()?;
        }
        Ok(s)
    }

    /// Waits for more encrypted data.
    fn more(&mut self) -> Result<(), String> {
        match self.stream.receive(&mut self.incoming, TIMEOUT_MS) {
            Ok(true) => Ok(()),
            Ok(false) => Err("the connection was cut off".into()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Processes what has arrived and sends what is due. `data` is sent once possible;
    /// received content is added to `out`.
    fn advance(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> Result<Need, String> {
        let mut outgoing: Vec<u8> = Vec::new();
        loop {
            let UnbufferedStatus { mut discard, state, .. } =
                self.tls.process_tls_records(&mut self.incoming);
            let mut need = None;
            // Sending needs `self.stream`, which `state` does not borrow.
            let state = match state {
                Ok(s) => s,
                Err(e) => {
                    // Tells the other side why, as far as that is still possible.
                    self.incoming.clear();
                    if let Ok(ConnectionState::EncodeTlsData(mut alert)) =
                        self.tls.process_tls_records(&mut []).state
                    {
                        let mut buf = [0; 64];
                        if let Ok(n) = alert.encode(&mut buf) {
                            let _ = self.stream.send(&buf[..n]);
                        }
                    }
                    return Err(explain(&e));
                }
            };
            match state {
                ConnectionState::ReadTraffic(mut traffic) => {
                    while let Some(record) = traffic.next_record() {
                        let record = record.map_err(|e| explain(&e))?;
                        discard += record.discard;
                        out.extend_from_slice(record.payload);
                    }
                }
                ConnectionState::EncodeTlsData(mut part) => {
                    let start = outgoing.len();
                    let mut size = 1024;
                    let n = loop {
                        outgoing.resize(start + size, 0);
                        match part.encode(&mut outgoing[start..]) {
                            Ok(n) => break n,
                            Err(EncodeError::InsufficientSize(e)) => size = e.required_size,
                            Err(e) => return Err(e.to_string()),
                        }
                    };
                    outgoing.truncate(start + n);
                }
                ConnectionState::TransmitTlsData(part) => {
                    self.stream.send(&outgoing).map_err(|e| e.to_string())?;
                    outgoing.clear();
                    part.done();
                }
                ConnectionState::BlockedHandshake => need = Some(Need::Input),
                ConnectionState::WriteTraffic(mut traffic) => {
                    while !data.is_empty() {
                        let (now, later) = data.split_at(data.len().min(4096));
                        let mut buf = alloc::vec![0; now.len() + 256];
                        let n = match traffic.encrypt(now, &mut buf) {
                            Ok(n) => n,
                            Err(EncryptError::InsufficientSize(e)) => {
                                buf.resize(e.required_size, 0);
                                traffic.encrypt(now, &mut buf).map_err(|e| e.to_string())?
                            }
                            Err(e) => return Err(e.to_string()),
                        };
                        self.stream.send(&buf[..n]).map_err(|e| e.to_string())?;
                        data = later;
                    }
                    need = Some(Need::Nothing);
                }
                ConnectionState::PeerClosed | ConnectionState::Closed => {
                    self.ended = true;
                    need = Some(Need::Nothing);
                }
                _ => return Err("unexpected state of the encryption".into()),
            }
            self.incoming.drain(..discard);
            if let Some(need) = need {
                return Ok(need);
            }
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), String> {
        let mut early = core::mem::take(&mut self.early);
        let result = self.advance(data, &mut early).map(drop);
        self.early = early;
        result
    }

    /// Like [`Stream::receive_or`]. `true` with it if the connection has ended.
    pub fn receive_or(&mut self, out: &mut Vec<u8>, other: Cap, buf: &mut [u8; MAX_MESSAGE], wait: Wait) -> Result<(Option<Received>, bool), String> {
        if !self.early.is_empty() {
            out.append(&mut self.early);
            return Ok((None, false));
        }
        let r = match self.stream.receive_or(&mut self.incoming, other, buf, wait) {
            Err(SysError::TimedOut) => return Ok((None, false)),
            r => r.map_err(|e| alloc::format!("{e:?}"))?,
        };
        if r.is_none() {
            self.advance(&[], out)?;
        }
        Ok((r, self.ended || self.stream.has_ended()))
    }

    /// Adds received content to `out`. `false` once the other side has properly ended the
    /// connection; if it was cut off, that is an error.
    pub fn receive(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        let before = out.len();
        out.append(&mut self.early);
        loop {
            self.advance(&[], out)?;
            if out.len() > before {
                return Ok(true);
            }
            if self.ended {
                return Ok(false);
            }
            self.more()?;
        }
    }
}

/// The usual reasons in plain words.
fn explain(e: &rustls::Error) -> String {
    use rustls::{CertificateError as C, Error};
    let why = match e {
        Error::InvalidCertificate(c) => match c {
            C::Expired | C::ExpiredContext { .. } => "its certificate has expired",
            C::NotValidYet | C::NotValidYetContext { .. } => "its certificate is not valid yet (is the clock right?)",
            C::NotValidForName | C::NotValidForNameContext { .. } => "its certificate belongs to another site",
            C::UnknownIssuer => "nobody trustworthy vouches for its certificate",
            C::Revoked => "its certificate was withdrawn",
            _ => return alloc::format!("not safe: {e}"),
        },
        _ => return alloc::format!("not safe: {e}"),
    };
    alloc::format!("not safe: {why}")
}
