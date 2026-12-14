//! Checks that run on the Windows CI runner. The runner is an administrator,
//! not LocalSystem, so the pipe must refuse it. Run as LocalSystem, the same
//! test also checks the client's process id, and a process started in a
//! session is checked for its privileges (the runner lacks `SeTcbPrivilege`,
//! so it cannot start one there).
#![cfg(windows)]

use std::io::ErrorKind;

use devicemesh_winsession::{
    InputDesktop, client_session_and_pid, input_desktop_name, pipe_server, sessions,
    spawn_in_session,
};
use tokio::net::windows::named_pipe::ClientOptions;

fn is_local_system() -> bool {
    std::process::Command::new("whoami")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .eq_ignore_ascii_case("nt authority\\system")
        })
        .unwrap_or(false)
}

#[tokio::test(flavor = "current_thread")]
async fn pipe_refuses_other_accounts_and_a_second_first_instance() {
    let name = format!(
        r"\\.\pipe\devicemesh-winsession-test-{}",
        std::process::id()
    );
    let server = match pipe_server(&name, true) {
        Ok(server) => server,
        Err(e) => panic!("create: {e}"),
    };
    // Another first instance of the same name fails, so nobody can own it first.
    assert!(pipe_server(&name, true).is_err());
    let opened = ClientOptions::new().open(&name);
    if !is_local_system() {
        match opened {
            Ok(_) => panic!("a client that is not LocalSystem opened the pipe"),
            Err(e) => assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{e}"),
        }
        return;
    }
    // As LocalSystem the client gets in, and the server sees this process.
    if let Err(e) = opened {
        panic!("LocalSystem could not open the pipe: {e}");
    }
    if let Err(e) = server.connect().await {
        panic!("connect: {e}");
    }
    match client_session_and_pid(&server) {
        Ok((_, pid)) => assert_eq!(pid, std::process::id()),
        Err(e) => panic!("client: {e}"),
    }
}

#[test]
fn sessions_leave_out_session_zero() {
    let list = match sessions() {
        Ok(list) => list,
        Err(e) => panic!("sessions: {e}"),
    };
    assert!(list.iter().all(|s| s.id != 0), "{list:?}");
}

#[test]
fn process_in_a_session_has_no_tcb_privilege() {
    if !is_local_system() {
        // Only LocalSystem can start a process in a session.
        return;
    }
    let session = match sessions() {
        Ok(list) => match list.first() {
            Some(session) => session.id,
            // No desktop session on this machine: nothing to start in.
            None => return,
        },
        Err(e) => panic!("sessions: {e}"),
    };
    let out = std::env::temp_dir().join(format!(
        "devicemesh-winsession-priv-{}.txt",
        std::process::id()
    ));
    let Some(out_text) = out.to_str() else {
        panic!("temp path is not Unicode")
    };
    let cmd = std::path::Path::new(r"C:\Windows\System32\cmd.exe");
    let child = match spawn_in_session(
        session,
        cmd,
        &["/c", "whoami", "/priv", ">", out_text],
        None,
    ) {
        Ok(child) => child,
        Err(e) => panic!("spawn: {e}"),
    };
    match child.wait() {
        Ok(code) => assert_eq!(code, 0),
        Err(e) => panic!("wait: {e}"),
    }
    let text = match std::fs::read_to_string(&out) {
        Ok(text) => text,
        Err(e) => panic!("read {}: {e}", out.display()),
    };
    let _ = std::fs::remove_file(&out);
    assert!(text.contains("SeChangeNotifyPrivilege"), "{text}");
    for gone in [
        "SeTcbPrivilege",
        "SeAssignPrimaryTokenPrivilege",
        "SeDebugPrivilege",
        "SeImpersonatePrivilege",
    ] {
        assert!(!text.contains(gone), "{gone} left:\n{text}");
    }
}

// The input desktop of the runner's session: `Default` when the tests run in
// an interactive session (nothing is locked, no UAC prompt shows). In session
// 0, or a service's own window station, `OpenInputDesktop` fails with access
// denied; then the check is skipped, because there is no input desktop to
// follow.
#[test]
fn a_thread_follows_the_input_desktop() {
    let input = match input_desktop_name() {
        Ok(name) => name,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            eprintln!("skipped: no input desktop for this process ({e})");
            return;
        }
        Err(e) => panic!("input desktop: {e}"),
    };
    assert!(!input.is_empty());
    // A new thread owns no window, so SetThreadDesktop may move it.
    let worker = std::thread::spawn(move || {
        let mut desktop = match InputDesktop::new() {
            Ok(desktop) => desktop,
            Err(e) => panic!("thread desktop: {e}"),
        };
        let first = desktop.name().to_owned();
        let moved = match desktop.follow() {
            Ok(moved) => moved,
            Err(e) => panic!("follow from {first} to {input}: {e}"),
        };
        assert!(desktop.name().eq_ignore_ascii_case(&input));
        assert_eq!(moved, !first.eq_ignore_ascii_case(&input));
        // Nothing changed since: the second call stays and leaks no handle.
        for _ in 0..100 {
            assert!(matches!(desktop.follow(), Ok(false)));
        }
        assert_eq!(
            desktop.is_user_desktop(),
            input.eq_ignore_ascii_case("Default")
        );
    });
    if worker.join().is_err() {
        panic!("the worker thread failed");
    }
}
