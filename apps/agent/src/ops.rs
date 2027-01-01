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

/// `display`: the report of [`crate::display::info`], the same as in `Hello`; `load`: of [`load`].
pub fn status(alias: &str, endpoint: &Endpoint, display: &DisplayInfo, load: Load) -> OpState {
    let up = System::uptime().map_or_else(|_| "unknown".into(), duration);
    let os = System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    let addrs = crate::net::addresses(endpoint, 0).1;
    done(format!(
        "{alias}: online\nOS: {os}\nAgent: {AGENT_VERSION}\nUptime: {up}\n{}Addresses: {}\n{}",
        health_lines(memory(), main_disk(), load),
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

/// The status values that take a moment to read: see [`load`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Load {
    /// Percent of all CPUs in use over a short time. None: the system did not say.
    pub cpu: Option<f32>,
    /// None: no battery, or the system cannot tell.
    pub battery: Option<Battery>,
}

/// The charge of all batteries of the device together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    /// 0 to 100.
    pub percent: f32,
    pub power: Power,
}

/// Where the power comes from, as the battery says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Power {
    /// The system does not say.
    Unknown,
    Full,
    /// Plugged in, but not charging: for example held at a charge limit.
    PluggedIn,
    Charging,
    OnBattery,
}

/// The CPU load and the battery. Blocks for about [`sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`] (the
/// CPU load is the change between two reads), so the caller runs it on a blocking thread.
pub fn load() -> Load {
    Load {
        cpu: cpu_usage(),
        battery: battery(),
    }
}

fn cpu_usage() -> Option<f32> {
    let mut sys = System::new().ok()?;
    sys.refresh_cpu_usage();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    sys.refresh_cpu_usage();
    let used = sys.global_cpu_usage();
    (!sys.cpus().is_empty() && used.is_finite()).then(|| used.clamp(0.0, 100.0))
}

fn battery() -> Option<Battery> {
    use starship_battery::State;
    let manager = starship_battery::Manager::new().ok()?;
    let parts: Vec<(f32, f32, Power)> = manager
        .batteries()
        .ok()?
        .flatten()
        .map(|b| {
            let power = match b.state() {
                State::Charging => Power::Charging,
                State::Discharging | State::Empty => Power::OnBattery,
                State::Full => Power::Full,
                State::Paused => Power::PluggedIn,
                State::Unknown => Power::Unknown,
            };
            (b.state_of_charge().value, b.energy_full().value, power)
        })
        .collect();
    combine(&parts)
}

/// One charge for all batteries: `(charge from 0 to 1, full energy, power)` each. The charge is
/// weighted by the full energy when every battery tells it. The power that matters most wins:
/// one battery that runs down means the device runs on battery. None: no battery.
fn combine(parts: &[(f32, f32, Power)]) -> Option<Battery> {
    let parts: Vec<_> = parts
        .iter()
        .filter(|(charge, full, _)| charge.is_finite() && full.is_finite())
        .collect();
    let power = parts.iter().map(|p| p.2).max()?;
    let sum_full: f32 = parts.iter().map(|p| p.1.max(0.0)).sum();
    let charge = if parts.iter().all(|p| p.1 > 0.0) {
        parts.iter().map(|p| p.0 * p.1).sum::<f32>() / sum_full
    } else {
        parts.iter().map(|p| p.0).sum::<f32>() / parts.len() as f32
    };
    Some(Battery {
        percent: (charge * 100.0).clamp(0.0, 100.0),
        power,
    })
}

/// The status lines for memory, disk, CPU and battery, each ending in a newline; empty for a
/// value not known. Bots before 1.10.0 show the CPU and battery lines as the agent wrote them.
fn health_lines(memory: Option<(u64, u64)>, disk: Option<(u64, u64)>, load: Load) -> String {
    let gb = |b: u64| format!("{:.1}", b as f64 / 1e9);
    let mut out = String::new();
    if let Some((used, total)) = memory {
        out += &format!("Memory: {} of {} GB in use\n", gb(used), gb(total));
    }
    if let Some((free, total)) = disk {
        out += &format!("Disk: {} GB free of {} GB\n", gb(free), gb(total));
    }
    if let Some(cpu) = load.cpu {
        out += &format!("CPU: {cpu:.0}% in use\n");
    }
    if let Some(b) = load.battery {
        let power = match b.power {
            Power::Charging => " (charging)",
            Power::OnBattery => " (on battery)",
            Power::Full => " (full)",
            Power::PluggedIn => " (plugged in)",
            Power::Unknown => "",
        };
        out += &format!("Battery: {:.0}%{power}\n", b.percent);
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
                Some((120_400_000_000, 500_100_000_000)),
                Load::default()
            ),
            "Memory: 6.1 of 16.0 GB in use\nDisk: 120.4 GB free of 500.1 GB\n"
        );
        assert_eq!(health_lines(None, None, Load::default()), "");
        // This machine reports both.
        assert!(memory().is_some_and(|(u, t)| u <= t));
        assert!(main_disk().is_some_and(|(f, t)| f <= t));
    }

    #[test]
    fn health_lines_show_the_cpu_and_a_battery_only_when_known() {
        let load = |cpu, battery| Load { cpu, battery };
        let battery = |percent, power| Some(Battery { percent, power });
        assert_eq!(
            health_lines(None, None, load(Some(35.4), None)),
            "CPU: 35% in use\n"
        );
        for (power, line) in [
            (Power::Charging, "Battery: 81% (charging)\n"),
            (Power::OnBattery, "Battery: 81% (on battery)\n"),
            (Power::Full, "Battery: 81% (full)\n"),
            (Power::PluggedIn, "Battery: 81% (plugged in)\n"),
            (Power::Unknown, "Battery: 81%\n"),
        ] {
            assert_eq!(
                health_lines(None, None, load(None, battery(80.6, power))),
                line
            );
        }
        assert_eq!(
            health_lines(
                Some((1_000_000_000, 2_000_000_000)),
                None,
                load(Some(100.0), battery(14.0, Power::OnBattery))
            ),
            "Memory: 1.0 of 2.0 GB in use\nCPU: 100% in use\nBattery: 14% (on battery)\n"
        );
        // This machine reads a CPU load; a battery may or may not be there.
        assert!(cpu_usage().is_some_and(|c| (0.0..=100.0).contains(&c)));
        assert!(super::battery().is_none_or(|b| (0.0..=100.0).contains(&b.percent)));
    }

    #[test]
    fn batteries_combine_by_their_full_energy_and_the_power_that_matters() {
        assert_eq!(combine(&[]), None);
        assert_eq!(
            combine(&[(0.5, 100.0, Power::Charging)]),
            Some(Battery {
                percent: 50.0,
                power: Power::Charging
            })
        );
        // A big battery at 80% and a small one at 20%, one of them running down.
        assert_eq!(
            combine(&[(0.8, 300.0, Power::Full), (0.2, 100.0, Power::OnBattery)]),
            Some(Battery {
                percent: 65.0,
                power: Power::OnBattery
            })
        );
        // No full energy: the plain mean.
        assert_eq!(
            combine(&[(0.8, 0.0, Power::Unknown), (0.4, 50.0, Power::PluggedIn)]),
            Some(Battery {
                percent: 60.000_004,
                power: Power::PluggedIn
            })
        );
        assert_eq!(combine(&[(f32::NAN, 1.0, Power::Full)]), None);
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
