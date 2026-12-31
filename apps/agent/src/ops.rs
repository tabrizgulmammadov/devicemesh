//! The read-only MVP operations. Output is short plain text for the owner; no secrets.

use crate::{AGENT_VERSION, stun};
use devicemesh_protocol::{DisplayInfo, OpState};
use iroh::Endpoint;
use std::net::Ipv6Addr;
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

/// `display`: the report of [`crate::display::info`], the same as in `Hello`.
pub fn status(alias: &str, endpoint: &Endpoint, display: &DisplayInfo) -> OpState {
    let up = System::uptime().map_or_else(|_| "unknown".into(), duration);
    let os = System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    let addrs = crate::net::addresses(endpoint, 0).1;
    done(format!(
        "{alias}: online\nOS: {os}\nAgent: {AGENT_VERSION}\nUptime: {up}\n{}Addresses: {}\n{}",
        health_lines(memory(), main_disk()),
        addrs.len(),
        crate::display::status_lines(display)
    ))
}

/// Memory in use and in all, in bytes. None: the system did not say.
fn memory() -> Option<(u64, u64)> {
    let mut sys = System::new().ok()?;
    sys.refresh_memory();
    let total = sys.total_memory();
    (total > 0).then(|| (total.saturating_sub(sys.available_memory()), total))
}

/// Free and total bytes of the largest fixed disk: the system disk on most computers (on macOS
/// the Data volume, which holds the files).
fn main_disk() -> Option<(u64, u64)> {
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|d| !d.is_removable() && d.total_space() > 0)
        .max_by_key(|d| d.total_space())
        .map(|d| (d.available_space(), d.total_space()))
}

/// The status lines for memory and disk, each ending in a newline; empty for a value not known.
fn health_lines(memory: Option<(u64, u64)>, disk: Option<(u64, u64)>) -> String {
    let gb = |b: u64| format!("{:.1}", b as f64 / 1e9);
    let mut out = String::new();
    if let Some((used, total)) = memory {
        out += &format!("Memory: {} of {} GB in use\n", gb(used), gb(total));
    }
    if let Some((free, total)) = disk {
        out += &format!("Disk: {} GB free of {} GB\n", gb(free), gb(total));
    }
    out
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
    let direct = crate::net::addresses(endpoint, 0)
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
    let ipv4 = stun::public_ipv4(servers, stun::TIMEOUT);
    if let (Err(errors), None) = (&ipv4, ipv6) {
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
        ipv4.map_or_else(
            |_| "unknown".into(),
            |(ip, server)| format!("{ip} (from {server})")
        ),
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
    fn health_lines_show_memory_and_the_main_disk_in_gb() {
        assert_eq!(
            health_lines(
                Some((6_100_000_000, 16_000_000_000)),
                Some((120_400_000_000, 500_100_000_000))
            ),
            "Memory: 6.1 of 16.0 GB in use\nDisk: 120.4 GB free of 500.1 GB\n"
        );
        assert_eq!(health_lines(None, None), "");
        // This machine reports both.
        assert!(memory().is_some_and(|(u, t)| u <= t));
        assert!(main_disk().is_some_and(|(f, t)| f <= t));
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
