//! Wake-on-LAN through a neighbour device: each agent reports the MAC address and the IPv4
//! subnets of its wired and wireless network cards in `Hello` ([`Nic`]). To wake a sleeping
//! device, the bot asks another device of the owner in the same subnet to send the standard
//! magic packet ([`crate::Op::Wake`], [`magic_packet`]) to that subnet's broadcast address.

use crate::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::net::Ipv4Addr;

/// Most network cards one `Hello` reports; the agent keeps the first ones.
pub const MAX_NICS: usize = 8;
/// Most IPv4 subnets reported for one network card.
pub const MAX_NIC_SUBNETS: usize = 4;
/// The UDP ports a magic packet goes to: 9 (discard), the usual one, and 7 (echo).
pub const WAKE_PORTS: [u16; 2] = [9, 7];
/// Magic packets one agent sends at most in [`WAKE_WINDOW_SECS`]; more are refused.
pub const WAKE_LIMIT: usize = 10;
/// The window of [`WAKE_LIMIT`], in seconds.
pub const WAKE_WINDOW_SECS: u64 = 60;
/// Length of a magic packet: 6 bytes of 0xFF, then the MAC address 16 times.
pub const MAGIC_PACKET_LEN: usize = 6 + 16 * 6;

/// A 6-byte Ethernet MAC address, written `aa:bb:cc:dd:ee:ff` on the wire. Only a unicast
/// address that is not all zeros is valid: a magic packet for a group or broadcast address would
/// wake nothing that one owner asked for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mac([u8; 6]);

impl Mac {
    pub fn new(bytes: [u8; 6]) -> Result<Self, Error> {
        if bytes == [0; 6] {
            return Err(Error::Malformed("MAC address: all zeros".into()));
        }
        if bytes[0] & 1 == 1 {
            return Err(Error::Malformed(
                "MAC address: a group or broadcast address".into(),
            ));
        }
        Ok(Self(bytes))
    }

    pub fn bytes(&self) -> [u8; 6] {
        self.0
    }

    /// Read `aa:bb:cc:dd:ee:ff` or `aa-bb-cc-dd-ee-ff`, in either letter case.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let bad = || Error::Malformed("MAC address: six pairs of hex digits".into());
        let mut bytes = [0u8; 6];
        let mut parts = text.split([':', '-']);
        for b in &mut bytes {
            let part = parts.next().ok_or_else(bad)?;
            // from_str_radix takes a leading +, so check the digits first.
            if part.len() != 2 || !part.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(bad());
            }
            *b = u8::from_str_radix(part, 16).map_err(|_| bad())?;
        }
        if parts.next().is_some() {
            return Err(bad());
        }
        Self::new(bytes)
    }
}

impl std::fmt::Display for Mac {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl std::fmt::Debug for Mac {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl Serialize for Mac {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Mac {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Mac::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// One IPv4 address of a network card with its prefix length, written `192.168.1.20/24`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Subnet {
    addr: Ipv4Addr,
    prefix: u8,
}

impl Subnet {
    /// A prefix of 31 or 32 has no broadcast address, so it is not a subnet to wake in.
    pub fn new(addr: Ipv4Addr, prefix: u8) -> Result<Self, Error> {
        if prefix > 30 {
            return Err(Error::Malformed(
                "subnet: a prefix of 0 to 30 bits, so that it has a broadcast address".into(),
            ));
        }
        Ok(Self { addr, prefix })
    }

    pub fn addr(&self) -> Ipv4Addr {
        self.addr
    }

    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix))
            .unwrap_or(0)
    }

    /// The network address: the address with the host bits cleared.
    pub fn network(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.addr) & self.mask())
    }

    /// The directed broadcast address: the address with every host bit set.
    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.addr) | !self.mask())
    }

    /// `ip` is in this subnet.
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & self.mask() == u32::from(self.network())
    }

    /// Both addresses are in one IPv4 network: each is in the other's subnet. Two private
    /// networks of the same range at different places also match; the agent's own check of the
    /// broadcast address and the magic packet's reach (one network) keep that harmless.
    pub fn same_network(&self, other: &Subnet) -> bool {
        self.contains(other.addr) && other.contains(self.addr)
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

impl std::fmt::Debug for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl std::str::FromStr for Subnet {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || Error::Malformed("subnet: an IPv4 address, / and a prefix length".into());
        let (addr, prefix) = text.split_once('/').ok_or_else(bad)?;
        let addr: Ipv4Addr = addr.parse().map_err(|_| bad())?;
        let prefix: u8 = prefix.parse().map_err(|_| bad())?;
        Subnet::new(addr, prefix)
    }
}

impl Serialize for Subnet {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Subnet {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// One wired or wireless network card of a device, from its `Hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nic {
    pub mac: Mac,
    /// Its IPv4 addresses with their prefix; empty while the card has none (unplugged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ipv4: Vec<Subnet>,
    /// A Wi-Fi card. Wake-on-LAN over Wi-Fi works on few computers, so the bot tries a wired
    /// card first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wireless: bool,
}

/// The standard magic packet for `mac`: 6 bytes of 0xFF, then the MAC address 16 times.
pub fn magic_packet(mac: Mac) -> [u8; MAGIC_PACKET_LEN] {
    let mut packet = [0xFF; MAGIC_PACKET_LEN];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        *chunk = mac.0;
    }
    packet
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_magic_packet_is_six_ff_then_the_mac_sixteen_times() {
        let mac = Mac::parse("00:1A:2b:3c:4d:5e").unwrap();
        let p = magic_packet(mac);
        assert_eq!(p.len(), 102);
        assert_eq!(&p[..6], &[0xFF; 6]);
        for n in 0..16 {
            assert_eq!(
                &p[6 + n * 6..12 + n * 6],
                &[0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]
            );
        }
    }

    #[test]
    fn only_a_unicast_mac_of_six_bytes_is_taken() {
        let m = Mac::parse("aa-bb-cc-dd-ee-f0").unwrap();
        assert_eq!(m.to_string(), "aa:bb:cc:dd:ee:f0");
        assert_eq!(Mac::parse(&m.to_string()).unwrap(), m);
        for bad in [
            "",
            "aa:bb:cc:dd:ee",
            "aa:bb:cc:dd:ee:ff:00",
            "aa:bb:cc:dd:ee:f",
            "aa:bb:cc:dd:ee:fff",
            "gg:bb:cc:dd:ee:ff",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "01:00:5e:00:00:01",
            "+a:bb:cc:dd:ee:f0",
        ] {
            assert!(Mac::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(serde_json::to_string(&m).unwrap(), "\"aa:bb:cc:dd:ee:f0\"");
        assert!(serde_json::from_str::<Mac>("\"ff:ff:ff:ff:ff:ff\"").is_err());
    }

    #[test]
    fn the_broadcast_address_has_every_host_bit_set() {
        let s: Subnet = "192.168.1.20/24".parse().unwrap();
        assert_eq!(s.network(), Ipv4Addr::new(192, 168, 1, 0));
        assert_eq!(s.broadcast(), Ipv4Addr::new(192, 168, 1, 255));
        let s: Subnet = "10.1.130.7/17".parse().unwrap();
        assert_eq!(s.network(), Ipv4Addr::new(10, 1, 128, 0));
        assert_eq!(s.broadcast(), Ipv4Addr::new(10, 1, 255, 255));
        let s: Subnet = "172.16.5.9/30".parse().unwrap();
        assert_eq!(s.broadcast(), Ipv4Addr::new(172, 16, 5, 11));
        let s: Subnet = "8.8.8.8/0".parse().unwrap();
        assert_eq!(s.broadcast(), Ipv4Addr::BROADCAST);
        assert!("1.2.3.4/31".parse::<Subnet>().is_err());
        assert!("1.2.3.4/32".parse::<Subnet>().is_err());
        assert!("1.2.3.4".parse::<Subnet>().is_err());
        assert!("::1/64".parse::<Subnet>().is_err());
        assert_eq!(
            serde_json::to_string(&"10.0.0.2/8".parse::<Subnet>().unwrap()).unwrap(),
            "\"10.0.0.2/8\""
        );
    }

    #[test]
    fn two_addresses_share_a_network_when_each_is_in_the_others_subnet() {
        let a: Subnet = "192.168.1.20/24".parse().unwrap();
        let b: Subnet = "192.168.1.77/24".parse().unwrap();
        let c: Subnet = "192.168.2.5/24".parse().unwrap();
        let wide: Subnet = "192.168.1.9/16".parse().unwrap();
        assert!(a.same_network(&b));
        assert!(!a.same_network(&c));
        // A /16 holds the /24's address, and the /24 holds the /16's: one network.
        assert!(a.same_network(&wide));
        // The /16 holds 192.168.2.5, but the /24 of 192.168.2.5 does not hold 192.168.1.9.
        assert!(!c.same_network(&wide));
    }

    #[test]
    fn a_nic_without_subnets_or_wifi_stays_short_in_json() {
        let n = Nic {
            mac: Mac::parse("02:00:00:00:00:01").unwrap(),
            ipv4: Vec::new(),
            wireless: false,
        };
        let json = serde_json::to_string(&n).unwrap();
        assert_eq!(json, r#"{"mac":"02:00:00:00:00:01"}"#);
        assert_eq!(serde_json::from_str::<Nic>(&json).unwrap(), n);
        let w = Nic {
            ipv4: vec!["192.168.1.5/24".parse().unwrap()],
            wireless: true,
            ..n
        };
        let json = serde_json::to_string(&w).unwrap();
        assert_eq!(
            json,
            r#"{"mac":"02:00:00:00:00:01","ipv4":["192.168.1.5/24"],"wireless":true}"#
        );
        assert_eq!(serde_json::from_str::<Nic>(&json).unwrap(), w);
    }
}
