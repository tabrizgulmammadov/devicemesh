//! Rules without system calls: the session mapping, the command line, the
//! helper's privileges and the input desktop.

use std::io;

use devicemesh_protocol::SessionKind;

/// `WTSActive` of `WTS_CONNECTSTATE_CLASS`: a user is signed in and the session shows.
pub(crate) const STATE_ACTIVE: i32 = 0;
/// `WTSConnected`: the session is connected but nobody is signed in yet.
pub(crate) const STATE_CONNECTED: i32 = 1;
/// `WTSClientProtocolType` value for Remote Desktop (RDP).
pub(crate) const PROTOCOL_RDP: u16 = 2;

/// Whether a session can show a desktop at all.
///
/// Session 0 holds services and never has a desktop. Listener, down, reset,
/// init and disconnected sessions show nothing.
pub(crate) fn can_show(id: u32, state: i32) -> bool {
    id != 0 && matches!(state, STATE_ACTIVE | STATE_CONNECTED)
}

/// Which kind of session this is, or `None` when it cannot be shared.
pub(crate) fn session_kind(
    id: u32,
    console: u32,
    state: i32,
    protocol: u16,
    user: &str,
) -> Option<SessionKind> {
    if !can_show(id, state) {
        return None;
    }
    if id == console {
        return Some(if user.is_empty() {
            SessionKind::SignIn
        } else {
            SessionKind::Console
        });
    }
    if protocol == PROTOCOL_RDP {
        return Some(SessionKind::Remote);
    }
    Some(SessionKind::Other)
}

/// The command line for `CreateProcessAsUserW`, quoted by the rules of
/// `CommandLineToArgvW` and the Microsoft C runtime.
///
/// The program name is always quoted and must not hold a quote. An argument is
/// quoted when it is empty or holds a space, tab, newline or quote. Inside quotes,
/// backslashes are doubled only before a quote and at the end.
pub(crate) fn command_line(exe: &str, args: &[&str]) -> io::Result<String> {
    if exe.contains(['"', '\0']) || args.iter().any(|a| a.contains('\0')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a quote in the program path or a NUL in the command line",
        ));
    }
    let mut out = format!("\"{exe}\"");
    for arg in args {
        out.push(' ');
        push_arg(&mut out, arg);
    }
    Ok(out)
}

fn push_arg(out: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                // The backslashes already written stand for themselves only
                // when doubled; one more backslash escapes the quote.
                out.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        out.push(c);
    }
    // Backslashes before the closing quote are doubled.
    out.extend(std::iter::repeat_n('\\', backslashes));
    out.push('"');
}

/// The privileges the desktop helper keeps. Every other privilege is removed
/// from its token before it starts (an allowlist, so a privilege that a later
/// Windows adds, or that the service's required privileges let through, is
/// removed too).
///
/// `SeChangeNotifyPrivilege` (bypass traverse checking) is given to every
/// account by default, and programs expect it: without it, opening a file
/// checks each folder on its path. Nothing else is needed: the helper captures
/// the screen (GDI, DXGI), sends input (`SendInput`), opens its window station
/// and the input desktop (`OpenInputDesktop` and `SetThreadDesktop`, also for
/// the Winlogon desktop) and opens the agent's pipe. Windows checks each of
/// these against the object's access list, which grants the SYSTEM account by
/// its SID; no privilege is involved. The token keeps the SYSTEM SID, its
/// groups and the System integrity level.
pub(crate) const HELPER_PRIVILEGES: &[&str] = &["SeChangeNotifyPrivilege"];

/// Whether the helper keeps the privilege with this name. Names are compared
/// without case, as Windows compares them. A privilege whose name Windows
/// could not give (`None`) is not kept.
pub(crate) fn helper_keeps(name: Option<&str>) -> bool {
    name.is_some_and(|name| {
        HELPER_PRIVILEGES
            .iter()
            .any(|keep| keep.eq_ignore_ascii_case(name))
    })
}

/// The privileges to remove from a token that holds `held`, each given as its
/// id (a `LUID` on Windows) and its name when Windows knows it. The order of
/// `held` is kept.
pub(crate) fn privileges_to_remove<T: Copy>(held: &[(T, Option<String>)]) -> Vec<T> {
    held.iter()
        .filter(|(_, name)| !helper_keeps(name.as_deref()))
        .map(|&(id, _)| id)
        .collect()
}

/// The desktop of the signed-in user's programs in every window station.
/// Others in `winsta0`: `Winlogon`, the secure desktop (sign-in, lock screen,
/// UAC prompts, Ctrl+Alt+Del), `Screen-saver` on older Windows, and desktops
/// that programs create for themselves.
pub(crate) const USER_DESKTOP: &str = "Default";

/// Whether two desktop names name the same desktop. Windows compares object
/// names without case.
pub(crate) fn same_desktop(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether `name` is the signed-in user's desktop, [`USER_DESKTOP`].
pub(crate) fn is_user_desktop(name: &str) -> bool {
    same_desktop(name, USER_DESKTOP)
}

/// What `InputDesktop::follow` does with the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The thread is on the input desktop already.
    Stay,
    /// The input desktop is the thread's first desktop again: set that handle
    /// back and close the one opened for the other desktop.
    BackToFirst,
    /// Set the newly opened input desktop on the thread.
    Switch,
}

/// The step for a thread on desktop `current`, whose first desktop was
/// `first`, when the input desktop is `input`.
pub(crate) fn step(input: &str, current: &str, first: &str) -> Step {
    if same_desktop(input, current) {
        Step::Stay
    } else if same_desktop(input, first) {
        Step::BackToFirst
    } else {
        Step::Switch
    }
}

/// One entry of a folder's access list, as [`admin_only_folder`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ace {
    /// `ACE_HEADER::AceType`: 0 allow, 1 deny, anything else is refused.
    pub kind: u8,
    /// `INHERIT_ONLY_ACE`: the entry is only for new files and folders inside.
    pub inherit_only: bool,
    pub mask: u32,
    /// The SID as text, for example `S-1-5-18`.
    pub sid: String,
}

pub(crate) const ACE_ALLOW: u8 = 0;
pub(crate) const ACE_DENY: u8 = 1;
const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const CREATOR_OWNER: &str = "S-1-3-0";

/// Rights that change a folder or what is in it: write and append (add file, add folder), write
/// attributes and extended attributes, delete and delete child, change the access list or the
/// owner, the system access list, and the generic and maximum rights that include them.
pub(crate) const WRITE_RIGHTS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0010
    | 0x0000_0040
    | 0x0000_0100
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x0100_0000
    | 0x0200_0000
    | 0x1000_0000
    | 0x4000_0000;

/// The update helper's folder must be owned by SYSTEM or Administrators, and only they may change
/// it or its contents (audit O8): the install scripts give SYSTEM and Administrators full control
/// and the service account read. `dacl` is `None` for a NULL access list, which allows everyone.
/// An entry of a kind other than allow and deny is refused, because its effect is not checked.
pub(crate) fn admin_only_folder(owner: &str, dacl: Option<&[Ace]>) -> Result<(), String> {
    if owner != SYSTEM && owner != ADMINISTRATORS {
        return Err(format!("is owned by {owner}, not SYSTEM or Administrators"));
    }
    let Some(dacl) = dacl else {
        return Err("has no access list, so everyone may change it".into());
    };
    for ace in dacl {
        match ace.kind {
            ACE_DENY => {}
            ACE_ALLOW if ace.mask & WRITE_RIGHTS == 0 => {}
            ACE_ALLOW if ace.sid == SYSTEM || ace.sid == ADMINISTRATORS => {}
            // The creator of a new file inside: only SYSTEM and Administrators can create one.
            ACE_ALLOW if ace.sid == CREATOR_OWNER && ace.inherit_only => {}
            ACE_ALLOW => return Err(format!("lets {} change it", ace.sid)),
            kind => return Err(format!("has an access entry of kind {kind}")),
        }
    }
    Ok(())
}

/// A point on the virtual screen (all monitors, in pixels; a monitor left of or above the
/// primary one has negative coordinates) as the 0..=65535 value that `SendInput` takes with
/// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`. `origin` and `size` are the virtual screen's
/// (`SM_XVIRTUALSCREEN`, `SM_CXVIRTUALSCREEN`, ...). A point outside is kept on its edge.
pub(crate) fn virtual_desk_point(
    point: (i32, i32),
    origin: (i32, i32),
    size: (i32, i32),
) -> (i32, i32) {
    let one = |p: i32, o: i32, s: i32| {
        let last = i64::from(s.max(2)) - 1;
        let v = (i64::from(p) - i64::from(o)).clamp(0, last);
        // Round to the nearest: Windows maps the value back with v * last / 65535.
        ((v * 65535 + last / 2) / last) as i32
    };
    (
        one(point.0, origin.0, size.0),
        one(point.1, origin.1, size.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ace(kind: u8, sid: &str, mask: u32) -> Ace {
        Ace {
            kind,
            inherit_only: false,
            mask,
            sid: sid.into(),
        }
    }

    /// Audit O8: what the install scripts set passes; anything that lets another account change
    /// the folder does not.
    #[test]
    fn only_system_and_administrators_may_change_the_helper_folder() {
        const FULL: u32 = 0x001f_01ff;
        const READ_EXECUTE: u32 = 0x0012_00a9;
        let service = "S-1-5-80-1234";
        let installed = [
            ace(ACE_ALLOW, "S-1-5-18", FULL),
            ace(ACE_ALLOW, "S-1-5-32-544", FULL),
            ace(ACE_ALLOW, service, READ_EXECUTE),
        ];
        assert_eq!(admin_only_folder("S-1-5-32-544", Some(&installed)), Ok(()));
        assert_eq!(admin_only_folder("S-1-5-18", Some(&installed)), Ok(()));
        // Owned by the service account or a user.
        assert!(admin_only_folder(service, Some(&installed)).is_err());
        assert!(admin_only_folder("S-1-5-21-1-2-3-1001", Some(&installed)).is_err());
        // A NULL access list allows everyone.
        assert!(admin_only_folder("S-1-5-18", None).is_err());
        // Any write right for another account, also alone.
        for right in [
            0x2,
            0x4,
            0x10,
            0x40,
            0x100,
            0x1_0000,
            0x4_0000,
            0x8_0000,
            0x1000_0000,
            0x4000_0000,
        ] {
            let mut list = installed.to_vec();
            list.push(ace(ACE_ALLOW, service, right));
            assert!(
                admin_only_folder("S-1-5-18", Some(&list)).is_err(),
                "{right:#x}"
            );
        }
        let users = [ace(ACE_ALLOW, "S-1-5-32-545", 0x2)];
        assert!(admin_only_folder("S-1-5-18", Some(&users)).is_err());
        // Deny entries and inherit-only CREATOR OWNER are fine; another kind is not.
        let mut list = installed.to_vec();
        list.push(ace(ACE_DENY, "S-1-1-0", FULL));
        list.push(Ace {
            inherit_only: true,
            ..ace(ACE_ALLOW, "S-1-3-0", FULL)
        });
        assert_eq!(admin_only_folder("S-1-5-18", Some(&list)), Ok(()));
        list.push(ace(ACE_ALLOW, "S-1-3-0", FULL));
        assert!(admin_only_folder("S-1-5-18", Some(&list)).is_err());
        let object = [ace(5, "S-1-5-18", FULL)];
        assert!(admin_only_folder("S-1-5-18", Some(&object)).is_err());
    }

    #[test]
    fn session_zero_and_idle_states_are_skipped() {
        assert_eq!(session_kind(0, 1, STATE_ACTIVE, 0, "SYSTEM"), None);
        // WTSDisconnected (4), WTSListen (6), WTSDown (8).
        for state in [4, 6, 8] {
            assert_eq!(session_kind(2, 1, state, 0, "ann"), None);
        }
    }

    #[test]
    fn console_session_with_and_without_user() {
        assert_eq!(
            session_kind(1, 1, STATE_ACTIVE, 0, "ann"),
            Some(SessionKind::Console)
        );
        assert_eq!(
            session_kind(1, 1, STATE_CONNECTED, 0, ""),
            Some(SessionKind::SignIn)
        );
    }

    #[test]
    fn rdp_and_other_sessions() {
        assert_eq!(
            session_kind(3, 1, STATE_ACTIVE, PROTOCOL_RDP, "bob"),
            Some(SessionKind::Remote)
        );
        assert_eq!(
            session_kind(4, 1, STATE_ACTIVE, 0, "eve"),
            Some(SessionKind::Other)
        );
        // A console session reached over RDP is still the console.
        assert_eq!(
            session_kind(1, 1, STATE_ACTIVE, PROTOCOL_RDP, "ann"),
            Some(SessionKind::Console)
        );
    }

    fn line(args: &[&str]) -> String {
        match command_line(r"C:\Program Files\DeviceMesh\helper.exe", args) {
            Ok(line) => line,
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn program_is_quoted() {
        assert_eq!(line(&[]), r#""C:\Program Files\DeviceMesh\helper.exe""#);
    }

    #[test]
    fn plain_arguments_stay_as_they_are() {
        assert_eq!(
            line(&["--session", "3", r"C:\dir\file"]),
            r#""C:\Program Files\DeviceMesh\helper.exe" --session 3 C:\dir\file"#
        );
    }

    #[test]
    fn arguments_with_spaces_quotes_and_backslashes() {
        let cases = [
            ("", r#""""#),
            ("a b", r#""a b""#),
            ("tab\there", "\"tab\there\""),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r"C:\my dir\", r#""C:\my dir\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            (r#"a\\"b"#, r#""a\\\\\"b""#),
            (r"a\\b c", r#""a\\b c""#),
        ];
        for (arg, want) in cases {
            let got = line(&[arg]);
            let tail = got.rsplit_once(".exe\" ").map(|(_, t)| t);
            assert_eq!(tail, Some(want), "argument {arg:?}");
        }
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(command_line(r#"C:\a"b.exe"#, &[]).is_err());
        assert!(command_line(r"C:\a.exe", &["x\0y"]).is_err());
    }

    fn held(names: &[&str]) -> Vec<(u32, Option<String>)> {
        (0u32..)
            .zip(names)
            .map(|(id, name)| (id, Some((*name).to_owned())))
            .collect()
    }

    #[test]
    fn local_system_privileges_are_removed_except_change_notify() {
        // The privileges of a LocalSystem token, in the order Windows lists them.
        let system = held(&[
            "SeCreateTokenPrivilege",
            "SeAssignPrimaryTokenPrivilege",
            "SeLockMemoryPrivilege",
            "SeIncreaseQuotaPrivilege",
            "SeTcbPrivilege",
            "SeSecurityPrivilege",
            "SeTakeOwnershipPrivilege",
            "SeLoadDriverPrivilege",
            "SeSystemProfilePrivilege",
            "SeSystemtimePrivilege",
            "SeProfileSingleProcessPrivilege",
            "SeIncreaseBasePriorityPrivilege",
            "SeCreatePagefilePrivilege",
            "SeCreatePermanentPrivilege",
            "SeBackupPrivilege",
            "SeRestorePrivilege",
            "SeShutdownPrivilege",
            "SeDebugPrivilege",
            "SeAuditPrivilege",
            "SeSystemEnvironmentPrivilege",
            "SeChangeNotifyPrivilege",
            "SeUndockPrivilege",
            "SeManageVolumePrivilege",
            "SeImpersonatePrivilege",
            "SeCreateGlobalPrivilege",
            "SeIncreaseWorkingSetPrivilege",
            "SeTimeZonePrivilege",
            "SeCreateSymbolicLinkPrivilege",
            "SeDelegateSessionUserImpersonatePrivilege",
        ]);
        let remove = privileges_to_remove(&system);
        let kept: Vec<_> = system
            .iter()
            .filter(|(id, _)| !remove.contains(id))
            .filter_map(|(_, name)| name.as_deref())
            .collect();
        assert_eq!(kept, ["SeChangeNotifyPrivilege"]);
        assert_eq!(remove.len(), system.len() - 1);
    }

    #[test]
    fn agent_service_privileges_leave_only_change_notify() {
        // The agent's token with the required privileges of install-agent.ps1.
        let agent = held(&[
            "SeAssignPrimaryTokenPrivilege",
            "SeIncreaseQuotaPrivilege",
            "SeTcbPrivilege",
            "SeShutdownPrivilege",
            "SeChangeNotifyPrivilege",
        ]);
        assert_eq!(privileges_to_remove(&agent), [0, 1, 2, 3]);
    }

    #[test]
    fn names_compare_without_case_and_unknown_names_go() {
        assert!(helper_keeps(Some("SeChangeNotifyPrivilege")));
        assert!(helper_keeps(Some("SECHANGENOTIFYPRIVILEGE")));
        assert!(!helper_keeps(Some("SeTcbPrivilege")));
        assert!(!helper_keeps(Some("")));
        assert!(!helper_keeps(Some("SeChangeNotifyPrivilege ")));
        assert!(!helper_keeps(None));
        let mixed = vec![
            (7u32, None),
            (8, Some("sechangenotifyprivilege".to_owned())),
            (9, Some("SeFuturePrivilege".to_owned())),
        ];
        assert_eq!(privileges_to_remove(&mixed), [7, 9]);
    }

    #[test]
    fn nothing_held_nothing_to_remove() {
        assert!(privileges_to_remove::<u32>(&[]).is_empty());
    }

    #[test]
    fn desktop_names_compare_without_case() {
        assert!(same_desktop("Default", "default"));
        assert!(same_desktop("WINLOGON", "Winlogon"));
        assert!(!same_desktop("Default", "Winlogon"));
        assert!(!same_desktop("Default", "Default "));
        assert!(is_user_desktop("Default"));
        assert!(is_user_desktop("DEFAULT"));
        for other in [
            "Winlogon",
            "Screen-saver",
            "Disconnect",
            "KeePass-Secure",
            "",
        ] {
            assert!(!is_user_desktop(other), "{other}");
        }
    }

    #[test]
    fn follow_steps_through_a_lock_and_back() {
        // The helper starts on Default; the screen locks, then unlocks.
        assert_eq!(step("Default", "Default", "Default"), Step::Stay);
        assert_eq!(step("Winlogon", "Default", "Default"), Step::Switch);
        assert_eq!(step("Winlogon", "Winlogon", "Default"), Step::Stay);
        assert_eq!(step("winlogon", "Winlogon", "Default"), Step::Stay);
        assert_eq!(step("Default", "Winlogon", "Default"), Step::BackToFirst);
        // From one other desktop to another: a new handle, not the first one.
        assert_eq!(step("Screen-saver", "Winlogon", "Default"), Step::Switch);
    }

    #[test]
    fn a_helper_that_started_on_winlogon_switches_to_default() {
        // Started at the sign-in screen with `winsta0\default`, the first
        // desktop is still Default; were it Winlogon, Default is a switch.
        assert_eq!(step("Default", "Winlogon", "Winlogon"), Step::Switch);
        assert_eq!(step("Winlogon", "Default", "Winlogon"), Step::BackToFirst);
    }
}

/// SID text: `S-1-` and dash-separated decimal numbers, nothing an SDDL string could misread.
pub(crate) fn sid_like(text: &str) -> bool {
    text.len() <= 184
        && text.strip_prefix("S-1-").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .split('-')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

#[cfg(test)]
mod sid_tests {
    use super::{sid_like, virtual_desk_point};

    #[test]
    fn only_plain_sid_text_passes() {
        assert!(sid_like("S-1-5-21-1004336348-1177238915-682003330-1001"));
        assert!(sid_like("S-1-5-18"));
        for bad in [
            "",
            "S-1-",
            "S-1-5-",
            "S-1-5)(A;;GA;;;WD",
            "s-1-5-18",
            "S-1-5--18",
            "S-1-5-1x",
        ] {
            assert!(!sid_like(bad), "{bad}");
        }
    }

    #[test]
    fn a_point_on_a_second_monitor_maps_into_the_virtual_screen() {
        // Primary 2560x1440 at 0,0; a second 1920x1080 to its right: virtual 4480x1440.
        let (o, s) = ((0, 0), (4480, 1440));
        assert_eq!(virtual_desk_point((0, 0), o, s), (0, 0));
        assert_eq!(virtual_desk_point((4479, 1439), o, s), (65535, 65535));
        // The middle of the second monitor is right of the primary one, not clamped to it.
        let (x, _) = virtual_desk_point((2560 + 960, 540), o, s);
        assert_eq!(x, ((2560 + 960) * 65535 + 4479 / 2) / 4479);
        assert!(x > 65535 * 2560 / 4480);
        // A monitor left of the primary one: negative coordinates.
        let (o, s) = ((-1920, 0), (4480, 1440));
        assert_eq!(virtual_desk_point((-1920, 0), o, s).0, 0);
        assert_eq!(virtual_desk_point((-5000, 9999), o, s), (0, 65535));
    }
}
