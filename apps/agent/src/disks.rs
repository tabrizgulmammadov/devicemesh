//! The fixed disks of the status: every disk that holds files, one line each, the system disk
//! first. The choice is a pure function over the mounts that the system lists, so the rules for
//! Windows, macOS and Linux are tested on any machine.

/// At most this many disks in the status.
pub const MAX_DISKS: usize = 8;
/// A Linux or Unix mount smaller than this (in bytes) is a tool or boot partition, not a disk to
/// watch; the system disk always counts.
const MIN_UNIX_DISK: u64 = 1_000_000_000;

/// One mounted file system, as the system lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Linux: the device (`/dev/sda1`); Windows and macOS: the volume name.
    pub device: String,
    /// `C:\`, `/`, `/System/Volumes/Data`, `/home`.
    pub mount: String,
    /// `NTFS`, `apfs`, `ext4`, `tmpfs`.
    pub fs: String,
    pub removable: bool,
    /// In bytes.
    pub total: u64,
    /// Free for the user, in bytes.
    pub free: u64,
}

/// Whose rules pick the disks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Mac,
    /// Linux and the other Unix systems.
    Unix,
}

impl System {
    /// The system this agent runs on.
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else if cfg!(target_os = "macos") {
        Self::Mac
    } else {
        Self::Unix
    };
}

/// A disk of the status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    /// `C:` on Windows, the mount point elsewhere (`/`, `/home`, `/Volumes/Data`).
    pub label: String,
    /// In bytes, not above `total`.
    pub free: u64,
    /// In bytes, above zero.
    pub total: u64,
    /// The disk of the operating system: `C:` (the system drive), `/`.
    pub system: bool,
}

/// The fixed disks of this computer, the system disk first. Empty when the system lists none.
pub fn read() -> Vec<Disk> {
    let refresh = sysinfo::DiskRefreshKind::nothing().with_storage();
    let Ok(list) = sysinfo::Disks::new_with_refreshed_list_specifics(refresh) else {
        return Vec::new();
    };
    let mounts: Vec<Mount> = list
        .iter()
        .map(|d| Mount {
            device: d.name().to_string_lossy().into_owned(),
            mount: d.mount_point().to_string_lossy().into_owned(),
            fs: d.file_system().to_string_lossy().into_owned(),
            removable: d.is_removable(),
            total: d.total_space(),
            free: d.available_space(),
        })
        .collect();
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    pick(System::HERE, &system_drive, &mounts)
}

/// The disks to show: the fixed disks with a size, without pseudo file systems, system volumes
/// and second mounts of one disk; the system disk first, then by label; at most [`MAX_DISKS`].
/// `system_drive`: Windows' `%SystemDrive%` (`C:`).
pub fn pick(system: System, system_drive: &str, mounts: &[Mount]) -> Vec<Disk> {
    let mut out = match system {
        System::Windows => windows(system_drive, mounts),
        System::Mac => mac(mounts),
        System::Unix => unix(mounts),
    };
    for d in &mut out {
        d.free = d.free.min(d.total);
    }
    out.sort_by(|a, b| b.system.cmp(&a.system).then_with(|| a.label.cmp(&b.label)));
    out.truncate(MAX_DISKS);
    out
}

/// `C:` for `C:\` or `c:`; a folder mount (`C:\Data\`) without its last backslash.
fn drive_label(mount: &str) -> String {
    let label = mount.trim_end_matches('\\');
    if is_drive(label) {
        label.to_ascii_uppercase()
    } else {
        label.to_owned()
    }
}

/// `C:`: one ASCII letter and a colon.
pub fn is_drive(label: &str) -> bool {
    let b = label.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn windows(system_drive: &str, mounts: &[Mount]) -> Vec<Disk> {
    let system_drive = drive_label(system_drive);
    let mut out: Vec<Disk> = Vec::new();
    for m in mounts {
        let label = drive_label(&m.mount);
        if m.removable || m.total == 0 || label.is_empty() || out.iter().any(|d| d.label == label) {
            continue;
        }
        out.push(Disk {
            system: label == system_drive,
            label,
            free: m.free,
            total: m.total,
        });
    }
    out
}

/// `path` is `base` or inside it.
fn under(path: &str, base: &str) -> bool {
    path.strip_prefix(base)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// macOS: the system volume `/` and the Data volume `/System/Volumes/Data` share one APFS
/// container, shown once as `/` with the Data volume's numbers (it holds the files). Both are the
/// internal disk even when the system cannot tell whether they sit on an internal bus (then the
/// list calls them removable). The other system volumes, Time Machine snapshots and APFS
/// volumes of a container already shown are left out.
fn mac(mounts: &[Mount]) -> Vec<Disk> {
    const DATA: &str = "/System/Volumes/Data";
    let sized = |mount: &str| mounts.iter().find(|m| m.mount == mount && m.total > 0);
    let mut out: Vec<Disk> = Vec::new();
    // The (total, free) of the APFS containers shown: their volumes report the same numbers.
    let mut containers: Vec<(u64, u64)> = Vec::new();
    if let Some(m) = sized(DATA).or_else(|| sized("/")) {
        if m.fs == "apfs" {
            containers.push((m.total, m.free));
        }
        out.push(Disk {
            label: "/".into(),
            free: m.free,
            total: m.total,
            system: true,
        });
    }
    for m in mounts {
        let skip = m.removable
            || m.total == 0
            || m.mount == "/"
            || under(&m.mount, "/System/Volumes")
            || under(&m.mount, "/private/var/vm")
            || under(&m.mount, "/dev")
            || under(&m.mount, "/Volumes/Recovery")
            || under(&m.mount, "/Library/Developer/CoreSimulator")
            || m.mount.contains("com.apple.TimeMachine")
            || m.mount.contains(".timemachine")
            || matches!(m.fs.as_str(), "devfs" | "autofs" | "nullfs" | "lifs")
            || (m.fs == "apfs" && containers.contains(&(m.total, m.free)))
            || out.iter().any(|d| d.label == m.mount);
        if skip {
            continue;
        }
        if m.fs == "apfs" {
            containers.push((m.total, m.free));
        }
        out.push(Disk {
            label: m.mount.clone(),
            free: m.free,
            total: m.total,
            system: false,
        });
    }
    out
}

/// File systems that hold no disk of their own: memory, kernel, container layers, snaps and
/// network shares.
const NOT_A_DISK: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "ramfs",
    "rootfs",
    "overlay",
    "aufs",
    "squashfs",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "devpts",
    "efivarfs",
    "autofs",
    "nsfs",
    "fusectl",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "mqueue",
    "hugetlbfs",
    "configfs",
    "binfmt_misc",
    "rpc_pipefs",
    "iso9660",
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "9p",
    "drvfs",
    "virtiofs",
];

/// Mount points of boot, snap and container files, not disks to watch.
const NOT_A_DISK_MOUNT: &[&str] = &[
    "/boot/efi",
    "/efi",
    "/snap",
    "/var/snap",
    "/var/lib/snapd",
    "/var/lib/docker",
    "/var/lib/containerd",
    "/var/lib/kubelet",
    "/run",
    "/proc",
    "/sys",
    "/dev",
];

/// Linux and other Unix systems: the real file systems, each device once (a bind mount or a
/// second btrfs subvolume of `/` is left out, and so is a mount with the very numbers of one
/// shown), each of at least 1 GB, `/` first. USB sticks count as removable.
fn unix(mounts: &[Mount]) -> Vec<Disk> {
    let mut sorted: Vec<&Mount> = mounts.iter().collect();
    sorted.sort_by_key(|m| (m.mount != "/", m.mount.len()));
    let mut out: Vec<Disk> = Vec::new();
    let mut devices: Vec<&str> = Vec::new();
    for m in sorted {
        let run_media = under(&m.mount, "/run/media");
        // In a container `/` is an overlay with the numbers of the host's disk: it stays.
        let root_overlay = m.mount == "/" && m.fs == "overlay";
        let skip = m.removable
            || m.total == 0
            || (m.total < MIN_UNIX_DISK && m.mount != "/")
            || !m.mount.starts_with('/')
            || (NOT_A_DISK.contains(&m.fs.as_str()) && !root_overlay)
            || m.fs.starts_with("fuse.")
            || (!run_media && NOT_A_DISK_MOUNT.iter().any(|b| under(&m.mount, b)))
            || m.device.starts_with("/dev/loop")
            || m.device.starts_with("/dev/zram")
            || devices.contains(&m.device.as_str())
            // A file bind-mounted into a container (`/etc/hosts`) shows the numbers of a disk
            // already in the list, to the byte.
            || out.iter().any(|d| d.label == m.mount || (d.total, d.free) == (m.total, m.free));
        if skip {
            continue;
        }
        if !m.device.is_empty() {
            devices.push(&m.device);
        }
        out.push(Disk {
            label: m.mount.clone(),
            free: m.free,
            total: m.total,
            system: m.mount == "/",
        });
    }
    out
}

/// The disk lines of the status, each ending in a newline. First `Disk: X GB free of Y GB` for
/// the system disk (or the largest one), as agents 1.8.0 and 1.9.0 wrote it: bots before 1.10.0
/// read only this line, for `/alert` and the translation, and pass the named lines on as they
/// are. Then one line per disk with its label: `Disk C: X GB free of Y GB`,
/// `Disk /home: X GB free of Y GB`. A bot since 1.10.0 reads the named lines and leaves the
/// first one out.
pub fn lines(disks: &[Disk]) -> String {
    let gb = |b: u64| format!("{:.1}", b as f64 / 1e9);
    let main = disks
        .iter()
        .find(|d| d.system)
        .or_else(|| disks.iter().max_by_key(|d| d.total));
    let Some(main) = main else {
        return String::new();
    };
    let mut out = format!("Disk: {} GB free of {} GB\n", gb(main.free), gb(main.total));
    for d in disks {
        let head = if is_drive(&d.label) {
            d.label.clone()
        } else {
            format!("{}:", d.label)
        };
        out += &format!("Disk {head} {} GB free of {} GB\n", gb(d.free), gb(d.total));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn m(device: &str, mount: &str, fs: &str, removable: bool, total: u64, free: u64) -> Mount {
        Mount {
            device: device.into(),
            mount: mount.into(),
            fs: fs.into(),
            removable,
            total: total * GB,
            free: free * GB,
        }
    }

    /// (label, free GB, total GB, system)
    fn shown(disks: &[Disk]) -> Vec<(&str, u64, u64, bool)> {
        disks
            .iter()
            .map(|d| (d.label.as_str(), d.free / GB, d.total / GB, d.system))
            .collect()
    }

    #[test]
    fn windows_shows_every_fixed_drive_by_its_letter_the_system_drive_first() {
        let mounts = [
            m("Data", "D:\\", "NTFS", false, 1000, 800),
            m("", "E:\\", "FAT32", true, 32, 30),
            m("Windows", "C:\\", "NTFS", false, 270, 40),
            m("", "c:\\", "NTFS", false, 270, 40),
            m("Empty", "F:\\", "NTFS", false, 0, 0),
            m("Folder", "C:\\Mount\\Games\\", "NTFS", false, 500, 100),
        ];
        let disks = pick(System::Windows, "C:", &mounts);
        assert_eq!(
            shown(&disks),
            [
                ("C:", 40, 270, true),
                ("C:\\Mount\\Games", 100, 500, false),
                ("D:", 800, 1000, false),
            ]
        );
        // Another system drive.
        let disks = pick(System::Windows, "d:\\", &mounts);
        assert_eq!(disks[0].label, "D:");
        assert!(disks[0].system && !disks[1].system);
    }

    #[test]
    fn a_mac_shows_its_apfs_container_once_even_when_called_removable() {
        // What sysinfo lists on macOS: only the volumes that Finder shows, and on some Macs the
        // internal volumes are flagged removable (the system cannot tell the bus).
        let mounts = [
            m("Macintosh HD", "/", "apfs", true, 494, 12),
            m("Data", "/System/Volumes/Data", "apfs", true, 494, 120),
            m("VM", "/System/Volumes/VM", "apfs", false, 494, 120),
            m(
                "Preboot",
                "/System/Volumes/Preboot",
                "apfs",
                false,
                494,
                120,
            ),
            m("Update", "/System/Volumes/Update", "apfs", false, 494, 120),
            m("xarts", "/System/Volumes/xarts", "apfs", false, 1, 1),
            m(
                "iSCPreboot",
                "/System/Volumes/iSCPreboot",
                "apfs",
                false,
                1,
                1,
            ),
            m("Hardware", "/System/Volumes/Hardware", "apfs", false, 1, 1),
            m("", "/dev", "devfs", false, 1, 0),
            m(
                "snap",
                "/Volumes/com.apple.TimeMachine.localsnapshots/Backups.backupdb/x",
                "apfs",
                false,
                494,
                120,
            ),
            // A second APFS volume in the same container: the same numbers.
            m("Work", "/Volumes/Work", "apfs", false, 494, 120),
            // A second internal disk and a USB stick.
            m("Archive", "/Volumes/Archive", "apfs", false, 2000, 1500),
            m("STICK", "/Volumes/STICK", "msdos", true, 16, 10),
        ];
        let disks = pick(System::Mac, "C:", &mounts);
        assert_eq!(
            shown(&disks),
            [
                ("/", 120, 494, true),
                ("/Volumes/Archive", 1500, 2000, false)
            ]
        );
        // An older macOS with one volume at `/`.
        let old = [m("Macintosh HD", "/", "hfs", false, 250, 50)];
        assert_eq!(shown(&pick(System::Mac, "", &old)), [("/", 50, 250, true)]);
        assert!(pick(System::Mac, "", &[]).is_empty());
    }

    #[test]
    fn linux_leaves_out_pseudo_file_systems_snaps_containers_and_second_mounts() {
        let mounts = [
            m("/dev/nvme0n1p1", "/boot/efi", "vfat", false, 1, 1),
            m("tmpfs", "/tmp", "tmpfs", false, 8, 8),
            m(
                "overlay",
                "/var/lib/docker/overlay2/abc/merged",
                "overlay",
                false,
                500,
                300,
            ),
            m("/dev/loop3", "/snap/core22/1234", "squashfs", false, 1, 0),
            m("/dev/nvme0n1p2", "/var/lib/docker", "ext4", false, 500, 300),
            m("/dev/nvme0n1p2", "/", "ext4", false, 500, 300),
            m("/dev/nvme0n1p2", "/home", "ext4", false, 500, 300),
            m("/dev/sdb1", "/mnt/data", "xfs", false, 4000, 1000),
            m("/dev/sdc1", "/run/media/me/USB", "vfat", true, 64, 60),
            m(
                "/dev/sdd1",
                "/run/media/me/Backup",
                "ext4",
                false,
                2000,
                1900,
            ),
            m("server:/share", "/mnt/share", "nfs4", false, 9000, 100),
            m("sshfs", "/mnt/remote", "fuse.sshfs", false, 100, 50),
            m("/dev/sda1", "/boot", "ext4", false, 1, 1),
            Mount {
                total: GB - 1,
                ..m("/dev/vdc", "/opt/tool", "ext4", false, 0, 0)
            },
        ];
        let disks = pick(System::Unix, "", &mounts);
        assert_eq!(
            shown(&disks),
            [
                ("/", 300, 500, true),
                ("/boot", 1, 1, false),
                ("/mnt/data", 1000, 4000, false),
                ("/run/media/me/Backup", 1900, 2000, false),
            ]
        );
    }

    #[test]
    fn at_most_eight_disks_and_free_never_above_total() {
        let mounts: Vec<Mount> = (0..12)
            .map(|i| {
                m(
                    &format!("/dev/sd{i}"),
                    &format!("/mnt/d{i:02}"),
                    "ext4",
                    false,
                    10 + i,
                    20 + i,
                )
            })
            .collect();
        let disks = pick(System::Unix, "", &mounts);
        assert_eq!(disks.len(), MAX_DISKS);
        assert!(disks.iter().all(|d| d.free == d.total), "{disks:?}");
        assert_eq!(disks[0].label, "/mnt/d00");
        // In a container.
        let docker = [
            m("overlay", "/", "overlay", false, 100, 40),
            m("/dev/vda1", "/etc/hosts", "ext4", false, 100, 40),
        ];
        assert_eq!(
            shown(&pick(System::Unix, "", &docker)),
            [("/", 40, 100, true)]
        );
    }

    #[test]
    fn lines_start_with_the_old_line_of_the_system_disk_then_name_each_disk() {
        let disk = |label: &str, free, total, system| Disk {
            label: label.into(),
            free,
            total,
            system,
        };
        assert_eq!(
            lines(&[
                disk("C:", 39_700_000_000, 270_000_000_000, true),
                disk("D:", 800_100_000_000, 1_000_200_000_000, false),
            ]),
            "Disk: 39.7 GB free of 270.0 GB\nDisk C: 39.7 GB free of 270.0 GB\n\
             Disk D: 800.1 GB free of 1000.2 GB\n"
        );
        // No system disk: the old line shows the largest.
        assert_eq!(
            lines(&[
                disk("/mnt/a", GB, 2 * GB, false),
                disk("/Volumes/My Data", 3 * GB, 4 * GB, false),
            ]),
            "Disk: 3.0 GB free of 4.0 GB\nDisk /mnt/a: 1.0 GB free of 2.0 GB\n\
             Disk /Volumes/My Data: 3.0 GB free of 4.0 GB\n"
        );
        assert_eq!(lines(&[]), "");
    }

    #[test]
    fn this_machine_lists_a_disk() {
        // The test machines (Linux, macOS and Windows CI) all have a system disk.
        let disks = read();
        assert!(disks.iter().all(|d| d.free <= d.total && d.total > 0));
        assert!(disks.first().is_some_and(|d| d.system), "{disks:?}");
    }

    #[test]
    fn zz_temporary_list_the_raw_disks_of_this_machine() {
        let Ok(list) = sysinfo::Disks::new_with_refreshed_list() else {
            panic!("no disk list");
        };
        let raw: Vec<_> = list
            .iter()
            .map(|d| {
                (
                    d.name().to_string_lossy().into_owned(),
                    d.mount_point().to_string_lossy().into_owned(),
                    d.file_system().to_string_lossy().into_owned(),
                    d.is_removable(),
                    d.total_space(),
                    d.available_space(),
                )
            })
            .collect();
        panic!("RAW DISKS {raw:#?}\nPICKED {:#?}", read());
    }
}
