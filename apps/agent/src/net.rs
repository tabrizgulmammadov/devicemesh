//! The agent's iroh endpoint and its addresses: bind, relay mode, the address set for events
//! and VPN interfaces (ADR 0003, docs/NETWORKING.md).

use crate::AgentError;
use devicemesh_protocol::{ALPN, Addresses, DESKTOP_ALPN, PEER_FILE_ALPN, SigningKey};
use iroh::endpoint::{BindOpts, presets};
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl, SecretKey, Watcher};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

/// Bind the endpoint on `port` (IPv4 required, IPv6 if the host has it). Port 0 picks a free port.
/// `relay`: the owner's opt-in relay (ADR 0003 point 4). None: relay off.
pub async fn bind(
    key: &SigningKey,
    port: u16,
    relay: Option<&RelayUrl>,
) -> Result<Endpoint, AgentError> {
    let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
    Endpoint::builder(presets::Minimal)
        .relay_mode(relay_mode(relay))
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .alpns(vec![
            ALPN.to_vec(),
            DESKTOP_ALPN.to_vec(),
            PEER_FILE_ALPN.to_vec(),
        ])
        .bind_addr((Ipv4Addr::UNSPECIFIED, port))
        .map_err(|e| net(&e))?
        .bind_addr_with_opts(
            (Ipv6Addr::UNSPECIFIED, port),
            BindOpts::default().set_is_required(false),
        )
        .map_err(|e| net(&e))?
        .bind()
        .await
        .map_err(|e| net(&e))
}

/// One relay the owner chose, or none (ADR 0003 point 4).
pub fn relay_mode(relay: Option<&RelayUrl>) -> RelayMode {
    relay.map_or(RelayMode::Disabled, |url| {
        RelayMode::Custom(RelayMap::from(url.clone()))
    })
}

/// The address set for an event: endpoint addresses without loopback, and the port.
pub fn addresses(endpoint: &Endpoint, now_ms: u64) -> (Addresses, Vec<SocketAddr>) {
    let mut addrs: Vec<SocketAddr> = endpoint
        .addr()
        .ip_addrs()
        .copied()
        .filter(|a| !a.ip().is_loopback())
        .collect();
    addrs.sort_unstable();
    addrs.dedup();
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|s| s.is_ipv4())
        .map(SocketAddr::port);
    let public_ipv6 = addrs.iter().find_map(|a| match a.ip() {
        // Global unicast 2000::/3 (RFC 4291).
        IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => Some(ip),
        _ => None,
    });
    let (vpn, local) = split_vpn(&addrs, &vpn_ips());
    let found = Addresses {
        public_ipv4: None,
        public_ipv6,
        local,
        vpn,
        port,
        discovered_at: now_ms,
    };
    (found, addrs)
}

/// True when a label of an interface (name, Windows friendly name or description) marks a VPN.
/// The address range alone never does: carrier-grade NAT uses `100.64.0.0/10` too (docs/NETWORKING.md).
pub fn is_vpn_interface(labels: &[&str]) -> bool {
    labels.iter().any(|label| {
        let l = label.to_ascii_lowercase();
        let zerotier_linux =
            l.len() > 2 && l.starts_with("zt") && l[2..].chars().all(|c| c.is_ascii_alphanumeric());
        ["tun", "utun", "wg", "tailscale"]
            .iter()
            .any(|p| l.starts_with(p))
            || ["wireguard", "tailscale", "zerotier", "wintun"]
                .iter()
                .any(|w| l.contains(w))
            || zerotier_linux
    })
}

/// The addresses of the host interfaces that `is_vpn_interface` marks.
fn vpn_ips() -> HashSet<IpAddr> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| {
            let mut labels = vec![i.name.as_str()];
            labels.extend(i.friendly_name.as_deref());
            labels.extend(i.description.as_deref());
            is_vpn_interface(&labels)
        })
        .flat_map(|i| {
            let v4 = i.ipv4.iter().map(|n| IpAddr::V4(n.addr()));
            let v6 = i.ipv6.iter().map(|n| IpAddr::V6(n.addr()));
            v4.chain(v6).collect::<Vec<_>>()
        })
        .collect()
}

/// Split endpoint addresses into (VPN, local). An address is VPN only if a VPN interface holds it.
fn split_vpn(addrs: &[SocketAddr], vpn_ips: &HashSet<IpAddr>) -> (Vec<IpAddr>, Vec<IpAddr>) {
    addrs
        .iter()
        .map(SocketAddr::ip)
        .partition(|ip| vpn_ips.contains(ip))
}

/// An address set must stay the same this long before it goes out in `IP_CHANGED` (docs/NETWORKING.md).
pub const ADDR_QUIET: Duration = Duration::from_secs(60);

/// Wait for a change, then until no change came for `quiet`. False when the source is gone.
pub async fn settle<W: Watcher>(watcher: &mut W, quiet: Duration) -> bool {
    if watcher.updated().await.is_err() {
        return false;
    }
    loop {
        match tokio::time::timeout(quiet, watcher.updated()).await {
            Err(_) => return true,
            Ok(Err(_)) => return false,
            Ok(Ok(_)) => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use n0_watcher::Watchable;

    #[test]
    fn vpn_interfaces_are_told_apart_by_name_not_by_address() {
        for vpn in [
            &["tailscale0"][..],
            &["wg0"],
            &["utun4"],
            &["tun0"],
            &["ztabcdef12"],
            &["{4C1E-GUID}", "Tailscale", "Tailscale Tunnel"],
            &["{GUID}", "home", "WireGuard Tunnel"],
            &["{GUID}", "ZeroTier One [8056c2e21c000001]"],
        ] {
            assert!(is_vpn_interface(vpn), "{vpn:?}");
        }
        for plain in [
            &["eth0"][..],
            &["en0"],
            &["wlan0"],
            &["lo"],
            &["{GUID}", "Ethernet", "Intel(R) Ethernet Connection"],
            &["{GUID}", "Wi-Fi", "Intel(R) Wi-Fi 6 AX201"],
        ] {
            assert!(!is_vpn_interface(plain), "{plain:?}");
        }
    }

    #[test]
    fn a_carrier_grade_nat_address_on_a_plain_interface_stays_local() {
        let cgnat: SocketAddr = "100.64.1.2:47100".parse().unwrap();
        let tailscale: SocketAddr = "100.101.102.103:47100".parse().unwrap();
        let lan: SocketAddr = "192.168.1.10:47100".parse().unwrap();
        // Only the Tailscale address is on an interface that `is_vpn_interface` marks.
        let vpn_ips = HashSet::from([tailscale.ip()]);
        let (vpn, local) = split_vpn(&[cgnat, tailscale, lan], &vpn_ips);
        assert_eq!(vpn, vec![tailscale.ip()]);
        assert_eq!(local, vec![cgnat.ip(), lan.ip()]);
    }

    #[tokio::test(start_paused = true)]
    async fn settle_waits_until_the_value_is_quiet() {
        let value = Watchable::new(0);
        let mut watcher = value.watch();
        let start = tokio::time::Instant::now();
        let task = tokio::spawn(async move { settle(&mut watcher, Duration::from_secs(60)).await });
        tokio::time::sleep(Duration::from_secs(10)).await;
        value.set(1).unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
        value.set(2).unwrap();
        assert!(task.await.unwrap());
        assert_eq!(start.elapsed(), Duration::from_secs(100));
    }

    #[tokio::test(start_paused = true)]
    async fn settle_stops_when_the_source_is_gone() {
        let value = Watchable::new(0);
        let mut watcher = value.watch();
        drop(value);
        assert!(!settle(&mut watcher, Duration::from_secs(60)).await);
    }
}
