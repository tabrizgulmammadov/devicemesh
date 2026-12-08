//! The read-only MVP operations. Output is short plain text for the owner; no secrets.

use crate::{AGENT_VERSION, stun};
use devicemesh_protocol::OpState;
use iroh::Endpoint;
use std::net::Ipv6Addr;
use std::time::Duration;
use sysinfo::System;

/// `3 d 4 h 5 m` for a number of seconds.
pub fn duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3_600, secs % 3_600 / 60);
    if d > 0 {
        format!("{d} d {h} h {m} m")
    } else if h > 0 {
        format!("{h} h {m} m")
    } else {
        format!("{m} m")
    }
}

fn done(output: String) -> OpState {
    OpState::Completed {
        output: Some(output),
    }
}

pub fn uptime() -> OpState {
    match (System::uptime(), System::boot_time()) {
        (Ok(up), Ok(boot)) => done(format!("Up {} (boot at Unix time {boot}).", duration(up))),
        (Err(e), _) | (_, Err(e)) => OpState::Failed {
            reason: e.to_string(),
        },
    }
}

pub fn status(alias: &str, endpoint: &Endpoint) -> OpState {
    let up = System::uptime().map_or_else(|_| "unknown".into(), duration);
    let os = System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    let addrs = crate::node::addresses(endpoint, 0).1;
    done(format!(
        "{alias}: online\nOS: {os}\nAgent: {AGENT_VERSION}\nUptime: {up}\nAddresses: {}",
        addrs.len()
    ))
}

pub fn net_diag(endpoint: &Endpoint) -> OpState {
    let list = |v: Vec<String>| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.join(", ")
        }
    };
    let bound = endpoint
        .bound_sockets()
        .iter()
        .map(ToString::to_string)
        .collect();
    let direct = crate::node::addresses(endpoint, 0)
        .1
        .iter()
        .map(ToString::to_string)
        .collect();
    done(format!(
        "Bound: {}\nDirect addresses: {}\nRelay: off",
        list(bound),
        list(direct)
    ))
}

/// Public IPv4 from the first STUN server that answers; public IPv6 from the endpoint addresses.
pub fn public_ip(servers: &[String], ipv6: Option<Ipv6Addr>) -> OpState {
    let mut errors = Vec::new();
    let mut ipv4 = None;
    for server in servers {
        match stun::query(server, Duration::from_secs(3)) {
            Ok(addr) => {
                ipv4 = Some(format!("{} (from {server})", addr.ip()));
                break;
            }
            Err(e) => errors.push(e),
        }
    }
    if ipv4.is_none() && ipv6.is_none() {
        return OpState::Failed {
            reason: if servers.is_empty() {
                "no STUN server configured and no public IPv6".into()
            } else {
                format!("no answer: {}", errors.join("; "))
            },
        };
    }
    done(format!(
        "IPv4: {}\nIPv6: {}",
        ipv4.unwrap_or_else(|| "unknown".into()),
        ipv6.map_or_else(|| "none".into(), |ip| ip.to_string())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_is_short_and_readable() {
        assert_eq!(duration(59), "0 m");
        assert_eq!(duration(3_660), "1 h 1 m");
        assert_eq!(duration(2 * 86_400 + 3 * 3_600 + 4 * 60), "2 d 3 h 4 m");
    }

    #[test]
    fn public_ip_without_sources_fails_with_a_reason() {
        assert!(matches!(public_ip(&[], None), OpState::Failed { .. }));
        assert!(matches!(
            public_ip(&[], Some(Ipv6Addr::LOCALHOST)),
            OpState::Completed { .. }
        ));
    }
}
