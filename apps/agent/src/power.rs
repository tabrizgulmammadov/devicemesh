//! Restart, shutdown and the boot marker (ADR 0006, ADR 0007, ADR 0015). One OS program per
//! platform with fixed arguments: remote input selects only the `Op`, never a program or an argument.

use devicemesh_protocol::{Op, OpState};

/// How long a requested power operation may take before the agent reports `not_executed` (ADR 0006).
pub const WINDOW_MS: u64 = 10 * 60 * 1000;

/// Clock tolerance for the boot time check after a start (ADR 0006).
const BOOT_TOLERANCE_MS: u64 = 2 * 60 * 1000;

/// Boot marker. Linux: the kernel boot ID (clock-free). Windows and macOS: the boot time in seconds.
pub fn boot_id() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(id) = std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        return id.trim().to_owned();
    }
    sysinfo::System::boot_time().map_or_else(|_| "unknown".into(), |t| t.to_string())
}

/// Boot time in Unix milliseconds, if the OS gives it.
pub fn boot_time_ms() -> Option<u64> {
    sysinfo::System::boot_time()
        .ok()
        .map(|s| s.saturating_mul(1000))
}

/// `None` if a marker is unknown. A boot time marker moves with the wall clock, so it matches within 60 s (ADR 0007).
pub fn same_boot(a: &str, b: &str) -> Option<bool> {
    if a == "unknown" || b == "unknown" {
        return None;
    }
    Some(match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.abs_diff(y) <= 60,
        _ => a == b,
    })
}

/// `at_ms` is not before the boot, within the clock tolerance. `true` when the boot time is unknown.
pub fn after_boot(at_ms: u64, boot_time_ms: Option<u64>) -> bool {
    boot_time_ms.is_none_or(|b| at_ms.saturating_add(BOOT_TOLERANCE_MS) >= b)
}

/// Final state of a power operation that is still `executing` when the agent starts (ADR 0006, step 6).
pub fn recover(
    boot_before: &str,
    started_at: u64,
    deadline: u64,
    boot_now: &str,
    boot_time_ms: Option<u64>,
) -> OpState {
    match (same_boot(boot_before, boot_now), boot_time_ms) {
        (Some(true), _) => OpState::Interrupted,
        (Some(false), Some(t))
            if t.saturating_add(BOOT_TOLERANCE_MS) >= started_at
                && t <= deadline.saturating_add(BOOT_TOLERANCE_MS) =>
        {
            OpState::Completed { output: None }
        }
        _ => OpState::Uncertain,
    }
}

/// Ask the OS to restart or shut down now. `Ok` means the OS accepted the request, not that it ran.
pub fn request(op: Op) -> Result<(), String> {
    let restart = match op {
        Op::Restart => true,
        Op::Shutdown => false,
        _ => return Err("not a power operation".into()),
    };
    let (program, args) = command(restart);
    let out = std::process::Command::new(&program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program}: {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Needs `SeShutdownPrivilege` ("Shut down the system" right) in the agent account (ADR 0015).
/// `/f`: an unattended device must not wait for a save dialog; `p:0:0` logs "Other (Planned)".
#[cfg(windows)]
fn command(restart: bool) -> (String, [&'static str; 6]) {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    (
        format!(r"{root}\System32\shutdown.exe"),
        [
            if restart { "/r" } else { "/s" },
            "/t",
            "0",
            "/f",
            "/d",
            "p:0:0",
        ],
    )
}

/// logind checks polkit for the agent user (ADR 0007). `false`: polkit never asks for a password.
#[cfg(target_os = "linux")]
fn command(restart: bool) -> (String, [&'static str; 7]) {
    (
        "/usr/bin/busctl".into(),
        [
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            if restart { "Reboot" } else { "PowerOff" },
            "b",
            "false",
        ],
    )
}

/// A sudoers rule allows exactly these two command lines (ADR 0007). `-n`: fail instead of asking a password.
#[cfg(target_os = "macos")]
fn command(restart: bool) -> (String, [&'static str; 4]) {
    (
        "/usr/bin/sudo".into(),
        [
            "-n",
            "/sbin/shutdown",
            if restart { "-r" } else { "-h" },
            "now",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_800_000_000_000;

    #[test]
    fn boot_markers_compare_by_id_or_by_time() {
        assert_eq!(same_boot("1700000000", "1700000059"), Some(true));
        assert_eq!(same_boot("1700000000", "1700000061"), Some(false));
        assert_eq!(same_boot("4f0c-aa", "4f0c-aa"), Some(true));
        assert_eq!(same_boot("4f0c-aa", "77e1-bb"), Some(false));
        assert_eq!(same_boot("unknown", "unknown"), None);
    }

    #[test]
    fn recovery_follows_the_adr_0006_table() {
        let deadline = START + WINDOW_MS;
        let rec = |now: &str, t: Option<u64>| recover("old", START, deadline, now, t);
        assert_eq!(rec("old", Some(START + 1000)), OpState::Interrupted);
        assert_eq!(
            rec("new", Some(START + 30_000)),
            OpState::Completed { output: None }
        );
        // Clock tolerance of 2 minutes on both sides.
        assert_eq!(
            rec("new", Some(START - 100_000)),
            OpState::Completed { output: None }
        );
        assert_eq!(rec("new", Some(START - 200_000)), OpState::Uncertain);
        assert_eq!(rec("new", Some(deadline + 200_000)), OpState::Uncertain);
        assert_eq!(rec("new", None), OpState::Uncertain);
        assert_eq!(rec("unknown", Some(START)), OpState::Uncertain);
    }

    #[test]
    fn a_time_is_after_the_boot_within_the_clock_tolerance() {
        assert!(after_boot(START, Some(START)));
        assert!(after_boot(START - 100_000, Some(START)));
        assert!(!after_boot(START - 200_000, Some(START)));
        assert!(!after_boot(1_000, Some(START)));
        assert!(after_boot(1_000, None), "unknown boot time");
    }

    #[test]
    fn only_power_operations_reach_the_os() {
        assert!(request(Op::Status).is_err());
        assert!(request(Op::Uptime).is_err());
    }

    #[test]
    fn the_os_command_is_fixed() {
        let (program, args) = command(true);
        let (_, off) = command(false);
        assert!(program.starts_with('/') || program.ends_with(r"\System32\shutdown.exe"));
        assert_ne!(args.as_slice(), off.as_slice());
    }
}
