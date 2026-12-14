//! Checks that run on the Windows CI runner. The runner is an administrator,
//! not LocalSystem, so the pipe must refuse it.
#![cfg(windows)]

use std::io::ErrorKind;

use devicemesh_winsession::{pipe_server, sessions};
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
    let _server = match pipe_server(&name, true) {
        Ok(server) => server,
        Err(e) => panic!("create: {e}"),
    };
    // Another first instance of the same name fails, so nobody can own it first.
    assert!(pipe_server(&name, true).is_err());
    if is_local_system() {
        return;
    }
    match ClientOptions::new().open(&name) {
        Ok(_) => panic!("a client that is not LocalSystem opened the pipe"),
        Err(e) => assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{e}"),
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
