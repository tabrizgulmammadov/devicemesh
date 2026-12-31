//! Wake-on-LAN for a neighbour ([`devicemesh_protocol::Op::Wake`]): the agent reports its wired
//! and wireless network cards in `Hello` ([`nics`]), and on the bot's signed command sends the
//! standard magic packet to the broadcast address of one of its own subnets. It sends nothing
//! else: the bytes are always [`magic_packet`] of a checked MAC, the address is checked against
//! the host's own subnets here, and [`Limiter`] caps how often.

use devicemesh_protocol::{
    MAX_NIC_SUBNETS, MAX_NICS, Mac, Nic, OpState, Subnet, WAKE_LIMIT, WAKE_PORTS, WAKE_WINDOW_SECS,
    magic_packet,
};
use netdev::interface::types::InterfaceType;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

/// Rounds of packets: a switch that just woke a port may drop the first.
const ROUNDS: usize = 3;
/// Between two rounds.
const ROUND_GAP: Duration = Duration::from_millis(150);

/// Labels of virtual adapters (VM, container and Wi-Fi Direct ones): a magic packet for them
/// wakes nothing. Docker, libvirt and VirtualBox bridges also have a locally administered MAC.
const VIRTUAL: [&str; 10] = [
    "virtual",
    "vmware",
    "virtualbox",
    "vboxnet",
    "hyper-v",
    "docker",
    "veth",
    "virbr",
    "vmnet",
    "tap-windows",
];

/// The host's wired and wireless network cards, wired and those with IPv4 first, at most
/// [`MAX_NICS`].
pub fn nics() -> Vec<Nic> {
    from_interfaces(netdev::get_interfaces())
}

/// The cards of `list` that a magic packet can wake: Ethernet, Wi-Fi or a bridge (a Linux host's
/// address often sits on a bridge with the card's own MAC), with a globally unique unicast MAC,
/// and neither a VPN nor a virtual adapter.
fn from_interfaces(list: Vec<netdev::Interface>) -> Vec<Nic> {
    let mut out: Vec<Nic> = list
        .into_iter()
        .filter_map(|i| {
            let wireless = match i.if_type {
                InterfaceType::Wireless80211 => true,
                InterfaceType::Ethernet
                | InterfaceType::Ethernet3Megabit
                | InterfaceType::FastEthernetT
                | InterfaceType::FastEthernetFx
                | InterfaceType::GigabitEthernet
                | InterfaceType::Bridge => false,
                _ => return None,
            };
            let mut labels = vec![i.name.as_str()];
            labels.extend(i.friendly_name.as_deref());
            labels.extend(i.description.as_deref());
            if crate::net::is_vpn_interface(&labels) || is_virtual(&labels) {
                return None;
            }
            let bytes = i.mac_addr?.octets();
            // A locally administered address is made up by software (containers, VMs, random
            // Wi-Fi addresses): no card listens for it while the computer is off.
            if bytes[0] & 0b10 != 0 {
                return None;
            }
            let mac = Mac::new(bytes).ok()?;
            let ipv4: Vec<Subnet> = i
                .ipv4
                .iter()
                .filter(|n| !n.addr().is_loopback() && !n.addr().is_link_local())
                .filter_map(|n| Subnet::new(n.addr(), n.prefix_len()).ok())
                .take(MAX_NIC_SUBNETS)
                .collect();
            Some(Nic {
                mac,
                ipv4,
                wireless,
            })
        })
        .collect();
    out.sort_by_key(|n| (n.ipv4.is_empty(), n.wireless));
    // A bridge and its card share one MAC: keep the first, the one with the address.
    let mut seen = std::collections::HashSet::new();
    out.retain(|n| seen.insert(n.mac));
    out.truncate(MAX_NICS);
    out
}

fn is_virtual(labels: &[&str]) -> bool {
    labels.iter().any(|label| {
        let l = label.to_ascii_lowercase();
        VIRTUAL.iter().any(|v| l.contains(v))
    })
}

/// At most [`WAKE_LIMIT`] wake commands in [`WAKE_WINDOW_SECS`].
#[derive(Debug, Default)]
pub struct Limiter {
    sent: Mutex<VecDeque<u64>>,
}

impl Limiter {
    /// True, and counted, when one more is allowed at `now_ms`.
    pub fn take(&self, now_ms: u64) -> bool {
        let Ok(mut sent) = self.sent.lock() else {
            return false;
        };
        let window = WAKE_WINDOW_SECS * 1000;
        while sent
            .front()
            .is_some_and(|t| t.saturating_add(window) <= now_ms)
        {
            sent.pop_front();
        }
        if sent.len() >= WAKE_LIMIT {
            return false;
        }
        sent.push_back(now_ms);
        true
    }
}

/// The subnet of `own` whose directed broadcast address is `broadcast`, or why not.
pub fn own_subnet(broadcast: Ipv4Addr, own: &[Nic]) -> Result<Subnet, String> {
    own.iter()
        .flat_map(|n| &n.ipv4)
        .find(|s| s.broadcast() == broadcast)
        .copied()
        .ok_or_else(|| {
            format!("{broadcast} is not the broadcast address of a network of this device")
        })
}

/// Run one `wake` command: check, then send the magic packet for `mac` from the address of the
/// matching subnet to `broadcast` and to 255.255.255.255, ports 9 and 7, [`ROUNDS`] times.
pub async fn wake(limiter: &Limiter, mac: Mac, broadcast: Ipv4Addr, now_ms: u64) -> OpState {
    let failed = |reason: String| OpState::Failed { reason };
    let subnet = match own_subnet(broadcast, &nics()) {
        Ok(s) => s,
        Err(reason) => return failed(reason),
    };
    if !limiter.take(now_ms) {
        return failed(format!(
            "more than {WAKE_LIMIT} Wake-on-LAN signals in {WAKE_WINDOW_SECS} seconds; try again \
             in a minute"
        ));
    }
    match send(mac, subnet).await {
        Ok(()) => OpState::Completed {
            output: Some(format!("woke {mac} {broadcast}")),
        },
        Err(reason) => failed(reason),
    }
}

/// Bound to the subnet's own address, so the packet leaves on that card. The limited broadcast
/// may have no route on some hosts: the directed one must go out, the other may fail.
async fn send(mac: Mac, subnet: Subnet) -> Result<(), String> {
    let socket = tokio::net::UdpSocket::bind(SocketAddr::from((subnet.addr(), 0)))
        .await
        .map_err(|e| format!("UDP socket on {}: {e}", subnet.addr()))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("broadcast on {}: {e}", subnet.addr()))?;
    let packet = magic_packet(mac);
    let mut sent = false;
    let mut last = String::new();
    for round in 0..ROUNDS {
        if round > 0 {
            tokio::time::sleep(ROUND_GAP).await;
        }
        for to in [subnet.broadcast(), Ipv4Addr::BROADCAST] {
            for port in WAKE_PORTS {
                match socket.send_to(&packet, SocketAddr::from((to, port))).await {
                    Ok(_) if to == subnet.broadcast() => sent = true,
                    Ok(_) => {}
                    Err(e) => last = format!("send to {to}:{port}: {e}"),
                }
            }
        }
    }
    if sent { Ok(()) } else { Err(last) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use netdev::ipnet::Ipv4Net;

    fn card(name: &str, kind: InterfaceType, mac: [u8; 6], v4: &[(&str, u8)]) -> netdev::Interface {
        let mut i = netdev::Interface::dummy();
        i.name = name.into();
        i.if_type = kind;
        i.mac_addr = Some(netdev::MacAddr::from_octets(mac));
        i.ipv4 = v4
            .iter()
            .map(|(a, p)| Ipv4Net::new(a.parse().unwrap(), *p).unwrap())
            .collect();
        i
    }

    #[test]
    fn only_real_wired_and_wireless_cards_are_reported_wired_first() {
        let list = vec![
            card(
                "wlan0",
                InterfaceType::Wireless80211,
                [0x10, 1, 2, 3, 4, 5],
                &[("192.168.1.30", 24)],
            ),
            card(
                "eth0",
                InterfaceType::Ethernet,
                [0x00, 0x1a, 2, 3, 4, 6],
                &[("192.168.1.20", 24), ("169.254.3.4", 16)],
            ),
            card(
                "eth1",
                InterfaceType::Ethernet,
                [0x00, 0x1a, 2, 3, 4, 7],
                &[],
            ),
            card(
                "lo",
                InterfaceType::Loopback,
                [0x00, 0x1a, 2, 3, 4, 8],
                &[("127.0.0.1", 8)],
            ),
            card(
                "docker0",
                InterfaceType::Bridge,
                [0x02, 0x42, 1, 2, 3, 4],
                &[("172.17.0.1", 16)],
            ),
            card(
                "veth9a",
                InterfaceType::Ethernet,
                [0x00, 0x1b, 1, 2, 3, 4],
                &[],
            ),
            card(
                "tailscale0",
                InterfaceType::Tunnel,
                [0x00, 0x1c, 1, 2, 3, 4],
                &[("100.64.0.2", 10)],
            ),
            card(
                "wg0",
                InterfaceType::Ethernet,
                [0x00, 0x1d, 1, 2, 3, 4],
                &[("10.8.0.2", 24)],
            ),
            card("ppp0", InterfaceType::Ppp, [0x00, 0x1e, 1, 2, 3, 4], &[]),
            card("eth2", InterfaceType::Ethernet, [0; 6], &[("10.0.0.2", 8)]),
            card(
                "eth3",
                InterfaceType::Ethernet,
                [0x01, 0, 0x5e, 0, 0, 1],
                &[("10.0.0.3", 8)],
            ),
            card(
                "point",
                InterfaceType::Ethernet,
                [0x00, 0x1f, 1, 2, 3, 4],
                &[("10.9.9.9", 32)],
            ),
        ];
        let mut windows = card(
            "{GUID}",
            InterfaceType::Ethernet,
            [0x00, 0x15, 0x5d, 1, 2, 3],
            &[("172.20.0.1", 20)],
        );
        windows.description = Some("Hyper-V Virtual Ethernet Adapter".into());
        let mut list = list;
        list.push(windows);
        let nics = from_interfaces(list);
        let shown: Vec<String> = nics
            .iter()
            .map(|n| {
                let v4: Vec<String> = n.ipv4.iter().map(ToString::to_string).collect();
                format!("{} {} {}", n.mac, n.wireless, v4.join(","))
            })
            .collect();
        assert_eq!(
            shown,
            [
                "00:1a:02:03:04:06 false 192.168.1.20/24",
                "10:01:02:03:04:05 true 192.168.1.30/24",
                "00:1a:02:03:04:07 false ",
                // A /32 has no broadcast address: the card is listed without it.
                "00:1f:01:02:03:04 false ",
            ]
        );
    }

    #[test]
    fn only_the_broadcast_address_of_an_own_subnet_is_taken() {
        let own = vec![Nic {
            mac: Mac::parse("00:1a:02:03:04:06").unwrap(),
            ipv4: vec![
                "192.168.1.20/24".parse().unwrap(),
                "10.5.0.9/16".parse().unwrap(),
            ],
            wireless: false,
        }];
        let s = own_subnet("192.168.1.255".parse().unwrap(), &own).unwrap();
        assert_eq!(s.addr(), "192.168.1.20".parse::<Ipv4Addr>().unwrap());
        let s = own_subnet("10.5.255.255".parse().unwrap(), &own).unwrap();
        assert_eq!(s.prefix(), 16);
        for foreign in [
            "192.168.2.255",
            "192.168.1.20",
            "192.168.1.0",
            "255.255.255.255",
            "10.5.0.255",
            "8.8.8.8",
        ] {
            let err = own_subnet(foreign.parse().unwrap(), &own).unwrap_err();
            assert!(
                err.contains("not the broadcast address"),
                "{foreign}: {err}"
            );
        }
        assert!(own_subnet("192.168.1.255".parse().unwrap(), &[]).is_err());
    }

    #[test]
    fn at_most_ten_wakes_a_minute() {
        let l = Limiter::default();
        let t0 = 1_000_000;
        for n in 0..WAKE_LIMIT as u64 {
            assert!(l.take(t0 + n * 1000), "{n}");
        }
        assert!(!l.take(t0 + 30_000), "the 11th in the same minute");
        assert!(!l.take(t0 + 59_999));
        // The first one leaves the window: one more.
        assert!(l.take(t0 + 60_000));
        assert!(!l.take(t0 + 60_500));
        assert!(l.take(t0 + 61_000));
        // A quiet minute later: all ten again.
        for n in 0..WAKE_LIMIT as u64 {
            assert!(l.take(t0 + 200_000 + n), "{n}");
        }
    }

    #[tokio::test]
    async fn a_foreign_broadcast_address_sends_nothing_and_is_refused() {
        let l = Limiter::default();
        let mac = Mac::parse("00:11:22:33:44:55").unwrap();
        // TEST-NET-3: never a network of a test host.
        let state = wake(&l, mac, "203.0.113.255".parse().unwrap(), 5).await;
        match state {
            OpState::Failed { reason } => assert!(reason.contains("not the broadcast"), "{reason}"),
            other => panic!("{other:?}"),
        }
        // A refusal does not count against the limit.
        for n in 0..WAKE_LIMIT as u64 {
            assert!(l.take(10 + n));
        }
    }

    #[tokio::test]
    async fn the_packet_goes_out_on_an_own_subnet() {
        // Only where the host has a subnet with a broadcast address (CI runners do).
        let Some(subnet) = nics().iter().flat_map(|n| n.ipv4.clone()).next() else {
            return;
        };
        let l = Limiter::default();
        let mac = Mac::parse("00:11:22:33:44:55").unwrap();
        let state = wake(&l, mac, subnet.broadcast(), 5).await;
        assert_eq!(
            state,
            OpState::Completed {
                output: Some(format!("woke 00:11:22:33:44:55 {}", subnet.broadcast()))
            }
        );
    }
}
