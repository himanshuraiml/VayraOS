//! Userspace `netd` helpers: Ethernet header framing, DNS TTL cache & radio power-save (`no_std`).

pub const ETH_HDR_LEN: usize = 14;
pub const ETHERTYPE_SOFTBUS: u16 = 0x88B5;
pub const ETHERTYPE_IPV4: u16 = 0x0800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EthHeader {
    pub dst: [u8; 6],
    pub src: [u8; 6],
    pub ethertype: u16,
}

impl EthHeader {
    pub fn encode(self, out: &mut [u8]) -> bool {
        if out.len() < ETH_HDR_LEN {
            return false;
        }
        out[0..6].copy_from_slice(&self.dst);
        out[6..12].copy_from_slice(&self.src);
        out[12..14].copy_from_slice(&self.ethertype.to_be_bytes());
        true
    }

    pub fn decode(frame: &[u8]) -> Option<Self> {
        if frame.len() < ETH_HDR_LEN {
            return None;
        }
        let mut dst = [0u8; 6];
        let mut src = [0u8; 6];
        dst.copy_from_slice(&frame[0..6]);
        src.copy_from_slice(&frame[6..12]);
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        Some(Self {
            dst,
            src,
            ethertype,
        })
    }
}

#[derive(Clone, Copy)]
struct DnsEntry {
    name_hash: u64,
    ip: [u8; 4],
    expires_sec: u64,
}

/// Compact zero-allocation DNS cache avoiding redundant radio wakeups.
pub struct DnsCache<const N: usize> {
    entries: [Option<DnsEntry>; N],
}

impl<const N: usize> DnsCache<N> {
    pub const fn new() -> Self {
        Self { entries: [None; N] }
    }

    pub fn insert(&mut self, name_hash: u64, ip: [u8; 4], now_sec: u64, ttl_sec: u64) {
        let expires_sec = now_sec.saturating_add(ttl_sec);
        for slot in self.entries.iter_mut() {
            if slot.is_none() || slot.is_some_and(|e| e.name_hash == name_hash) {
                *slot = Some(DnsEntry {
                    name_hash,
                    ip,
                    expires_sec,
                });
                return;
            }
        }
        self.entries[0] = Some(DnsEntry {
            name_hash,
            ip,
            expires_sec,
        });
    }

    pub fn lookup(&self, name_hash: u64, now_sec: u64) -> Option<[u8; 4]> {
        self.entries
            .iter()
            .flatten()
            .find(|e| e.name_hash == name_hash && now_sec < e.expires_sec)
            .map(|e| e.ip)
    }
}

impl<const N: usize> Default for DnsCache<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_decodes_eth_header_and_caches_dns_ttl() {
        let hdr = EthHeader {
            dst: [0xFF; 6],
            src: [0x52, 0x54, 0, 0, 0, 1],
            ethertype: ETHERTYPE_SOFTBUS,
        };
        let mut buf = [0u8; 20];
        assert!(hdr.encode(&mut buf));
        assert_eq!(EthHeader::decode(&buf), Some(hdr));

        let mut dns: DnsCache<4> = DnsCache::new();
        dns.insert(0x1234, [10, 0, 2, 2], 100, 60);
        assert_eq!(dns.lookup(0x1234, 150), Some([10, 0, 2, 2]));
        assert_eq!(dns.lookup(0x1234, 160), None);
    }
}
