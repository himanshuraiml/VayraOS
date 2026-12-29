//! What a computer has to know for IPv6 besides carrying packets: what routers tell, which
//! addresses follow from that and for how long, and which address of another computer to try
//! first. Everything here comes from the network, so doubt means that it is ignored.

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv6Addr};

const ETHERNET: usize = 14;
const HEADER: usize = 40;
const HOPS: u8 = 0;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMP: u8 = 58;
const SOLICITATION: u8 = 133;
const QUERY: u8 = 130;
const REPORT: u8 = 143;
const ADVICE: u8 = 134;
const ALL_ROUTERS: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 2);
const ALL_LISTENERS: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 0x16);

/// So that a stranger cannot fill the memory with addresses.
pub const MAX_ADDRESSES: usize = 3;
const MAX_ROUTERS: usize = 2;
const MAX_NAMES: usize = 2;
/// An address that is in use does not end sooner than this because somebody says so.
const LEAST_REST_MS: u64 = 2 * 60 * 60 * 1000;

/// What a router said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub from: Ipv6Addr,
    /// How long it is a way to other networks, in seconds. 0: it is none.
    pub lifetime: u16,
    pub prefixes: Vec<Prefix>,
    /// Servers for names, and how many seconds to use them.
    pub names: Vec<(Ipv6Addr, u32)>,
}

/// The first half of the addresses in a network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefix {
    pub start: [u8; 8],
    /// All others with it can be reached without the router.
    pub is_near: bool,
    /// In seconds.
    pub valid: u32,
    pub preferred: u32,
}

/// The addresses, the kind of content and the content of a frame, if it is one of IPv6.
fn packet(frame: &[u8]) -> Option<(Ipv6Addr, Ipv6Addr, u8, &[u8])> {
    let p = frame.get(ETHERNET..).filter(|p| frame[12..14] == [0x86, 0xDD] && p.len() >= HEADER && p[0] >> 4 == 6)?;
    let address = |at: usize| Ipv6Addr::from(<[u8; 16]>::try_from(&p[at..at + 16]).expect("16 bytes"));
    let len = u16::from_be_bytes([p[4], p[5]]) as usize;
    Some((address(8), address(24), p[6], p.get(HEADER..HEADER + len)?))
}

fn is_ipv6(frame: &[u8]) -> bool {
    frame.get(12..14) == Some(&[0x86, 0xDD])
}

/// Whether a frame may come in. Addresses of IPv6 can be reached from everywhere, while with
/// IPv4 a router usually stands in between: so nobody may begin a connection with IPv6.
pub fn may_enter(frame: &[u8]) -> bool {
    if !is_ipv6(frame) {
        return true;
    }
    let Some((_, _, kind, content)) = packet(frame) else { return false };
    match kind {
        TCP => {
            const BEGIN: u8 = 1 << 1;
            const ANSWER: u8 = 1 << 4;
            content.get(13).is_some_and(|flags| flags & (BEGIN | ANSWER) != BEGIN)
        }
        UDP | ICMP => true,
        // Nothing else is needed, and it could hide the beginning of a connection.
        _ => false,
    }
}

fn sum(from: Ipv6Addr, to: Ipv6Addr, kind: u8, content: &[u8]) -> u16 {
    let len = (content.len() as u32).to_be_bytes();
    let words = |d: &[u8]| d.chunks(2).map(|w| u16::from_be_bytes([w[0], w.get(1).copied().unwrap_or(0)]) as u32).sum::<u32>();
    let mut all = words(&from.octets()) + words(&to.octets()) + words(&len) + kind as u32 + words(content);
    while all > 0xFFFF {
        all = (all & 0xFFFF) + (all >> 16);
    }
    !(all as u16)
}

/// Whether others can have this address, and it leads out of this computer.
fn is_one(a: Ipv6Addr) -> bool {
    !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.to_ipv4_mapped().is_some())
}

fn is_link_local(a: Ipv6Addr) -> bool {
    a.segments()[0] & 0xFFC0 == 0xFE80
}

/// Whether the whole world can have a way to it.
fn is_worldwide(a: Ipv6Addr) -> bool {
    a.octets()[0] >> 5 == 1
}

/// Reads a frame, if it is what a router says about its network.
pub fn read_advice(frame: &[u8]) -> Option<Advice> {
    let (from, to, kind, content) = packet(frame)?;
    // With fewer hops left it comes from another network.
    let is_near = frame[ETHERNET + 7] == 255 && is_link_local(from);
    if kind != ICMP || !is_near || content.len() < 16 || content[..2] != [ADVICE, 0] || sum(from, to, ICMP, content) != 0 {
        return None;
    }
    let mut advice = Advice {
        from,
        lifetime: u16::from_be_bytes([content[6], content[7]]),
        prefixes: Vec::new(),
        names: Vec::new(),
    };
    let mut rest = &content[16..];
    while !rest.is_empty() {
        let len = *rest.get(1)? as usize * 8;
        let (option, next) = rest.split_at_checked(len).filter(|_| len > 0)?;
        rest = next;
        let number = |at: usize| u32::from_be_bytes(option[at..at + 4].try_into().expect("4 bytes"));
        match option[0] {
            // Only with 64 bits, and if everybody may make their own address.
            3 if len == 32 && option[2] == 64 && option[3] & 0x40 != 0 => {
                let start: [u8; 8] = option[16..24].try_into().expect("8 bytes");
                let (valid, preferred) = (number(4), number(8));
                let example = with_id(start, [0, 0, 0, 0, 0, 0, 0, 1]);
                if preferred <= valid && is_one(example) && !is_link_local(example) {
                    advice.prefixes.push(Prefix { start, is_near: option[3] & 0x80 != 0, valid, preferred });
                }
            }
            25 if len >= 24 => {
                for a in option[8..].chunks_exact(16) {
                    let a = Ipv6Addr::from(<[u8; 16]>::try_from(a).expect("16 bytes"));
                    if is_one(a) {
                        advice.names.push((a, number(4)));
                    }
                }
            }
            _ => {}
        }
    }
    Some(advice)
}

/// Whether a router or switch asks which groups somebody listens to; see [`Network::report`].
pub fn asks_for_groups(frame: &[u8]) -> bool {
    packet(frame).is_some_and(|(from, _, kind, content)| {
        let is_near = frame[ETHERNET + 7] == 1 && is_link_local(from);
        kind == HOPS && is_near && content[..].starts_with(&[ICMP, 0]) && content.get(8) == Some(&QUERY)
    })
}

/// A short frame to a group of neighbours. `before` stands between the header and the content.
fn to_group(mac: [u8; 6], from: Ipv6Addr, to: Ipv6Addr, hops: u8, before: &[u8], mut content: Vec<u8>) -> Vec<u8> {
    let check = sum(from, to, ICMP, &content);
    content[2..4].copy_from_slice(&check.to_be_bytes());
    let mut frame = Vec::from([0x33, 0x33]);
    frame.extend_from_slice(&to.octets()[12..]);
    frame.extend_from_slice(&mac);
    let kind = if before.is_empty() { ICMP } else { HOPS };
    frame.extend_from_slice(&[0x86, 0xDD, 0x60, 0, 0, 0, 0, (before.len() + content.len()) as u8, kind, hops]);
    frame.extend_from_slice(&from.octets());
    frame.extend_from_slice(&to.octets());
    frame.extend_from_slice(before);
    frame.extend_from_slice(&content);
    frame
}

fn with_id(start: [u8; 8], id: [u8; 8]) -> Ipv6Addr {
    let mut all = [0; 16];
    all[..8].copy_from_slice(&start);
    all[8..].copy_from_slice(&id);
    all.into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Own {
    prefix: Prefix,
    valid_until: u64,
    preferred_until: u64,
}

/// The network as routers described it. All times are in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    id: [u8; 8],
    own: Vec<Own>,
    routers: Vec<(Ipv6Addr, u64)>,
    names: Vec<(Ipv6Addr, u64)>,
}

fn after(now: u64, seconds: u32) -> u64 {
    if seconds == u32::MAX { u64::MAX } else { now + seconds as u64 * 1000 }
}

/// Notes something and until when it holds. Without time left it is forgotten.
fn note(list: &mut Vec<(Ipv6Addr, u64)>, most: usize, a: Ipv6Addr, until: u64, now: u64) {
    let has_room = list.len() < most;
    match list.iter_mut().find(|l| l.0 == a) {
        Some(l) => l.1 = until,
        None if has_room => list.push((a, until)),
        None => {}
    }
    list.retain(|l| l.1 > now);
}

impl Network {
    /// `random` becomes the second half of the addresses. It must be new after every start, and
    /// not the number of the network card: that would tell everybody which computer this is.
    pub fn new(random: [u8; 8]) -> Self {
        let mut id = random;
        id[0] &= !2; // It was not given out by anybody.
        Self { id, own: Vec::new(), routers: Vec::new(), names: Vec::new() }
    }

    /// The address that only counts in this network.
    pub fn near(&self) -> Ipv6Addr {
        with_id([0xFE, 0x80, 0, 0, 0, 0, 0, 0], self.id)
    }

    /// Asks routers to say something now.
    pub fn ask_routers(&self, mac: [u8; 6]) -> Vec<u8> {
        let mut content = Vec::from([SOLICITATION, 0, 0, 0, 0, 0, 0, 0, 1, 1]);
        content.extend_from_slice(&mac);
        to_group(mac, self.near(), ALL_ROUTERS, 255, &[], content)
    }

    /// Says that this computer listens to the group in which others look for its addresses. Else
    /// some switches keep their questions back. All addresses have the same one.
    pub fn report(&self, mac: [u8; 6]) -> Vec<u8> {
        const FROM_ALL: u8 = 4;
        let group = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 1, 0xFF00 | self.id[5] as u16, u16::from_be_bytes([self.id[6], self.id[7]]));
        let mut content = Vec::from([REPORT, 0, 0, 0, 0, 0, 0, 1, FROM_ALL, 0, 0, 0]);
        content.extend_from_slice(&group.octets());
        // Routers look at it although it is not for them.
        to_group(mac, self.near(), ALL_LISTENERS, 1, &[ICMP, 0, 5, 2, 0, 0, 1, 0], content)
    }

    pub fn learn(&mut self, advice: &Advice, now: u64) {
        note(&mut self.routers, MAX_ROUTERS, advice.from, now + advice.lifetime as u64 * 1000, now);
        for (a, seconds) in &advice.names {
            note(&mut self.names, MAX_NAMES, *a, after(now, *seconds), now);
        }
        for p in &advice.prefixes {
            let (valid_until, preferred_until) = (after(now, p.valid), after(now, p.preferred));
            let has_room = self.own.len() < MAX_ADDRESSES;
            match self.own.iter_mut().find(|o| o.prefix.start == p.start) {
                Some(o) => {
                    // Anybody in the network can say this: it must not end an address at once.
                    let least = o.valid_until.min(now + LEAST_REST_MS);
                    *o = Own { prefix: *p, valid_until: valid_until.max(least), preferred_until };
                }
                None if p.valid > 0 && has_room => self.own.push(Own { prefix: *p, valid_until, preferred_until }),
                None => {}
            }
        }
        self.expire(now);
    }

    /// Forgets what holds no longer.
    pub fn expire(&mut self, now: u64) {
        self.own.retain(|o| o.valid_until > now);
        self.routers.retain(|r| r.1 > now);
        self.names.retain(|n| n.1 > now);
        // Those that should not be used for anything new are last.
        self.own.sort_by_key(|o| o.preferred_until <= now);
    }

    /// When [`Self::expire`] has something to do.
    pub fn next_change(&self, now: u64) -> Option<u64> {
        let own = self.own.iter().flat_map(|o| [o.valid_until, o.preferred_until]);
        let others = self.routers.iter().chain(&self.names).map(|o| o.1);
        own.chain(others).filter(|t| *t > now && *t != u64::MAX).min()
    }

    /// The addresses for the world, the best first, and how many bits say that another one is near.
    pub fn addresses(&self) -> impl Iterator<Item = (Ipv6Addr, u8)> + '_ {
        self.own.iter().map(|o| (with_id(o.prefix.start, self.id), if o.prefix.is_near { 64 } else { 128 }))
    }

    pub fn router(&self) -> Option<Ipv6Addr> {
        self.routers.first().map(|r| r.0)
    }

    pub fn names(&self) -> impl Iterator<Item = Ipv6Addr> + '_ {
        self.names.iter().map(|n| n.0)
    }

    /// Whether other networks can be reached.
    pub fn is_ready(&self) -> bool {
        !self.own.is_empty() && !self.routers.is_empty()
    }

    fn is_worldwide(&self) -> bool {
        self.addresses().next().is_some_and(|a| is_worldwide(a.0))
    }
}

/// How long to wait for the better kind of address once the other is known.
const RESOLVE_MS: u64 = 50;
/// How long an address may take before the next one is tried as well.
const NEXT_MS: u64 = 250;
/// Tries at the same time.
const MAX_TRIES: usize = 3;

/// Finds the address by which a computer can be reached: IPv6 is often there but does not work,
/// so if an answer takes long, others are tried at the same time (RFC 8305).
#[derive(Debug, Clone, Default)]
pub struct Race {
    left: Vec<IpAddr>,
    /// More addresses may come.
    pub is_searching: bool,
    /// There is a way to the world with IPv6.
    is_worldwide: bool,
    first_at: Option<u64>,
    next_at: u64,
    last: Option<IpAddr>,
}

impl Race {
    pub fn new(network: &Network, is_searching: bool) -> Self {
        Self { is_searching, is_worldwide: network.is_worldwide(), ..Self::default() }
    }

    pub fn found(&mut self, all: impl IntoIterator<Item = IpAddr>, now: u64) {
        self.left.extend(all.into_iter().filter(|a| match a {
            IpAddr::V4(a) => !a.is_unspecified(),
            IpAddr::V6(a) => is_one(*a),
        }));
        if !self.left.is_empty() {
            self.first_at.get_or_insert(now);
        }
    }

    /// With an address that counts only here, IPv4 is the better way to the world.
    fn is_better(&self, a: &IpAddr) -> bool {
        matches!(a, IpAddr::V6(a) if self.is_worldwide || !is_worldwide(*a))
    }

    /// The address to try now, while others are still `tried`.
    pub fn next(&mut self, tried: usize, now: u64) -> Option<IpAddr> {
        if now < self.wake_at(tried)? {
            return None;
        }
        // The best first, then one of the other kind.
        let best = |a: &IpAddr| match self.last {
            Some(last) => last.is_ipv6() != a.is_ipv6(),
            None => self.is_better(a),
        };
        let i = self.left.iter().position(best).or_else(|| self.left.iter().position(IpAddr::is_ipv4)).unwrap_or(0);
        self.next_at = now + NEXT_MS;
        self.last = Some(self.left.remove(i));
        self.last
    }

    /// When there is something to try next, if nothing else happens.
    pub fn wake_at(&self, tried: usize) -> Option<u64> {
        let first_at = self.first_at.filter(|_| !self.left.is_empty() && tried < MAX_TRIES)?;
        Some(match self.last {
            None if self.is_searching && !self.left.iter().any(|a| self.is_better(a)) => first_at + RESOLVE_MS,
            None => 0,
            Some(_) if tried == 0 => 0, // The one before said no.
            Some(_) => self.next_at,
        })
    }

    /// Nothing is left to try.
    pub fn is_lost(&self, tried: usize) -> bool {
        tried == 0 && self.left.is_empty() && !self.is_searching
    }

    /// Whether there was an address at all.
    pub fn has_tried(&self) -> bool {
        self.last.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;
    use std::vec;

    const ROUTER: &str = "fe80::1";
    const DAY: u32 = 86400;

    fn a(text: &str) -> Ipv6Addr {
        text.parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn frame(from: &str, to: &str, kind: u8, hops: u8, content: &[u8]) -> Vec<u8> {
        let mut f = vec![0; 12];
        f.extend_from_slice(&[0x86, 0xDD, 0x60, 0, 0, 0, (content.len() >> 8) as u8, content.len() as u8, kind, hops]);
        f.extend_from_slice(&a(from).octets());
        f.extend_from_slice(&a(to).octets());
        f.extend_from_slice(content);
        f
    }

    fn prefix_option(prefix: &str, flags: u8, valid: u32, preferred: u32) -> Vec<u8> {
        let mut o = vec![3, 4, 64, flags];
        o.extend_from_slice(&valid.to_be_bytes());
        o.extend_from_slice(&preferred.to_be_bytes());
        o.extend_from_slice(&[0; 4]);
        o.extend_from_slice(&a(prefix).octets());
        o
    }

    fn names_option(names: &[&str], seconds: u32) -> Vec<u8> {
        let mut o = vec![25, 1 + 2 * names.len() as u8, 0, 0];
        o.extend_from_slice(&seconds.to_be_bytes());
        names.iter().for_each(|n| o.extend_from_slice(&a(n).octets()));
        o
    }

    fn content(lifetime: u16, options: &[Vec<u8>]) -> Vec<u8> {
        let mut c = vec![ADVICE, 0, 0, 0, 64, 0, (lifetime >> 8) as u8, lifetime as u8, 0, 0, 0, 0, 0, 0, 0, 0];
        options.iter().for_each(|o| c.extend_from_slice(o));
        c
    }

    fn signed(from: &str, hops: u8, mut c: Vec<u8>) -> Vec<u8> {
        let check = sum(a(from), a("ff02::1"), ICMP, &c);
        c[2..4].copy_from_slice(&check.to_be_bytes());
        frame(from, "ff02::1", ICMP, hops, &c)
    }

    fn say(lifetime: u16, options: &[Vec<u8>]) -> Advice {
        read_advice(&signed(ROUTER, 255, content(lifetime, options))).unwrap()
    }

    fn all(n: &Network) -> Vec<std::string::String> {
        n.addresses().map(|(a, bits)| std::format!("{a}/{bits}")).collect()
    }

    const ID: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 7];

    #[test]
    fn advice_of_a_router() {
        let options = [vec![1, 1, 2, 0, 0, 0, 0, 1], prefix_option("2001:db8:1::", 0xC0, DAY, 3600), names_option(&["2001:db8::53", "fe80::53"], 600)];
        let said = say(1800, &options);
        assert_eq!((said.from, said.lifetime), (a(ROUTER), 1800));
        assert_eq!(said.prefixes, [Prefix { start: [0x20, 1, 0xD, 0xB8, 0, 1, 0, 0], is_near: true, valid: DAY, preferred: 3600 }]);
        assert_eq!(said.names, [(a("2001:db8::53"), 600), (a("fe80::53"), 600)]);
    }

    #[test]
    fn strange_advice_is_ignored() {
        let good = content(1800, &[prefix_option("2001:db8::", 0xC0, DAY, DAY)]);
        assert!(read_advice(&signed(ROUTER, 255, good.clone())).is_some());
        assert!(read_advice(&signed(ROUTER, 254, good.clone())).is_none(), "from another network");
        assert!(read_advice(&signed("2001:db8::1", 255, good.clone())).is_none(), "not from a neighbour");
        let mut changed = signed(ROUTER, 255, good.clone());
        *changed.last_mut().unwrap() ^= 1;
        assert!(read_advice(&changed).is_none(), "wrong sum");
        let endless = content(1800, &[vec![1, 0, 0, 0, 0, 0, 0, 0]]);
        assert!(read_advice(&signed(ROUTER, 255, endless)).is_none(), "an option without length");
        let whole = signed(ROUTER, 255, good);
        for n in 0..whole.len() {
            assert!(read_advice(&whole[..n]).is_none());
            let _ = may_enter(&whole[..n]);
        }
        // Prefixes from which no address may be made.
        let odd = [
            prefix_option("2001:db8::", 0x80, DAY, DAY),
            prefix_option("fe80::", 0xC0, DAY, DAY),
            prefix_option("ff02::", 0xC0, DAY, DAY),
            prefix_option("2001:db8::", 0xC0, 10, 20),
            names_option(&["::", "::1", "ff02::1", "::ffff:1.2.3.4"], 600),
        ];
        let said = say(1800, &odd);
        assert!(said.prefixes.is_empty() && said.names.is_empty(), "{said:?}");
    }

    #[test]
    fn the_question_to_routers() {
        let f = Network::new(ID).ask_routers([2, 0, 0, 0, 0, 1]);
        let (sender, to, kind, content) = packet(&f).unwrap();
        assert_eq!((sender, to, kind, content[0]), (a("fe80::7"), ALL_ROUTERS, ICMP, SOLICITATION));
        assert_eq!(sum(sender, to, kind, content), 0);
        assert_eq!((f[..6].to_vec(), content.len()), (vec![0x33, 0x33, 0, 0, 0, 2], 16));
    }

    #[test]
    fn the_group_for_questions() {
        let f = Network::new([1, 2, 3, 4, 5, 6, 7, 8]).report([2, 0, 0, 0, 0, 1]);
        let (from, to, kind, content) = packet(&f).unwrap();
        assert_eq!((from, to, kind), (a("fe80::102:304:506:708"), a("ff02::16"), HOPS));
        assert_eq!((&content[..8], sum(from, to, ICMP, &content[8..])), (&[ICMP, 0, 5, 2, 0, 0, 1, 0][..], 0));
        assert_eq!(content[8 + 12..], a("ff02::1:ff06:708").octets());
        let question = |hops| frame("fe80::1", "ff02::1", HOPS, hops, &[&[ICMP, 0, 5, 2, 0, 0, 1, 0, QUERY][..], &[0; 27]].concat());
        assert!(asks_for_groups(&question(1)) && !asks_for_groups(&question(9)) && !asks_for_groups(&f));
    }

    #[test]
    fn addresses_come_and_go() {
        let mut n = Network::new([0xFF, 0, 0, 0, 0, 0, 0, 7]);
        assert_eq!(n.near().to_string(), "fe80::fd00:0:0:7");
        n = Network::new(ID);
        assert!(!n.is_ready());
        n.learn(&say(1800, &[prefix_option("2001:db8:1::", 0xC0, DAY, DAY), prefix_option("fd00::", 0x40, u32::MAX, u32::MAX), names_option(&["fd00::53"], 600)]), 0);
        assert!(n.is_ready());
        assert_eq!(all(&n), ["2001:db8:1::7/64", "fd00::7/128"]);
        assert_eq!((n.router(), n.names().collect::<Vec<_>>()), (Some(a(ROUTER)), vec![a("fd00::53")]));
        assert_eq!(n.next_change(0), Some(600_000));
        // The first one is not wanted any more: it goes last, but is there for two more hours.
        n.learn(&say(1800, &[prefix_option("2001:db8:1::", 0xC0, 0, 0)]), 1000);
        assert_eq!(all(&n), ["fd00::7/128", "2001:db8:1::7/64"]);
        n.expire(1000 + LEAST_REST_MS);
        assert_eq!(all(&n), ["fd00::7/128"]);
        assert!(!n.is_ready() && n.names().next().is_none(), "nobody renewed the router");
        // A router that is none any more.
        n.learn(&say(1800, &[]), 0);
        assert!(n.is_ready());
        n.learn(&say(0, &[]), 0);
        assert!(!n.is_ready());
    }

    #[test]
    fn a_flood_of_prefixes() {
        let mut n = Network::new(ID);
        for i in 0..100 {
            let mut said = say(1800, &[prefix_option(&std::format!("2001:db8:{i:x}::"), 0xC0, DAY, DAY), names_option(&[&std::format!("fd00::{i:x}")], 600)]);
            said.from = a(&std::format!("fe80::{i:x}"));
            n.learn(&said, 0);
        }
        assert_eq!((n.own.len(), n.routers.len(), n.names.len()), (MAX_ADDRESSES, MAX_ROUTERS, MAX_NAMES));
    }

    #[test]
    fn nobody_connects_from_outside() {
        let tcp = |flags: u8| {
            let mut c = vec![0; 20];
            c[13] = flags;
            frame("2001:db8::1", "2001:db8::7", TCP, 64, &c)
        };
        assert!(!may_enter(&tcp(2)), "SYN");
        assert!(!may_enter(&tcp(0xC2)), "SYN with others");
        assert!(may_enter(&tcp(0x12)) && may_enter(&tcp(0x10)) && may_enter(&tcp(4)), "answers");
        let hidden = |first: u8| frame("2001:db8::1", "2001:db8::7", first, 64, &[&[TCP, 0, 1, 4, 0, 0, 0, 0][..], &[0; 13], &[2, 0, 0, 0, 0, 0, 0]].concat());
        assert!([0, 43, 44, 60, 41, 51].iter().all(|k| !may_enter(&hidden(*k))));
        assert!(may_enter(&[0; 60]), "not IPv6");
        assert!(!may_enter(&tcp(0x10)[..60]), "cut off");
    }

    fn race(own: &str, is_searching: bool) -> Race {
        let mut n = Network::new(ID);
        n.learn(&say(1800, &[prefix_option(own, 0xC0, DAY, DAY)]), 0);
        Race::new(&n, is_searching)
    }

    #[test]
    fn the_better_address_first() {
        let mut r = race("2001:db8::", true);
        assert!(!r.is_lost(0));
        r.found([ip("1.1.1.1")], 100);
        assert_eq!((r.next(0, 100), r.wake_at(0)), (None, Some(150)));
        r.found([ip("2606:4700::1"), ip("2606:4700::2")], 120);
        r.is_searching = false;
        assert_eq!(r.next(0, 120), Some(ip("2606:4700::1")));
        assert_eq!((r.next(1, 200), r.wake_at(1)), (None, Some(370)));
        assert_eq!(r.next(1, 370), Some(ip("1.1.1.1")));
        assert_eq!(r.next(1, 380), None);
        assert_eq!(r.next(0, 380), Some(ip("2606:4700::2")), "both said no");
        assert!(!r.is_lost(1) && r.is_lost(0) && r.has_tried());
    }

    #[test]
    fn servers_that_never_answer_for_ipv6() {
        let mut r = race("2001:db8::", true);
        r.found([ip("1.1.1.1")], 100);
        assert_eq!(r.next(0, 150), Some(ip("1.1.1.1")));
        assert!(!r.is_lost(0), "still searching");
        r.found([ip("2606:4700::1")], 160);
        assert_eq!(r.next(1, 400), Some(ip("2606:4700::1")));
    }

    #[test]
    fn an_address_that_counts_only_here() {
        let mut r = race("fd00::", false);
        r.found([ip("2606:4700::1"), ip("1.1.1.1")], 0);
        assert_eq!(r.next(0, 0), Some(ip("1.1.1.1")));
        let mut r = race("fd00::", false);
        r.found([ip("1.1.1.1"), ip("fd00::9")], 0);
        assert_eq!(r.next(0, 0), Some(ip("fd00::9")));
    }

    #[test]
    fn addresses_that_lead_nowhere() {
        let mut r = race("2001:db8::", false);
        r.found(["::", "::1", "ff02::1", "::ffff:10.0.0.1", "0.0.0.0"].map(ip), 0);
        assert!(r.next(0, 0).is_none() && r.is_lost(0) && !r.has_tried());
    }
}
