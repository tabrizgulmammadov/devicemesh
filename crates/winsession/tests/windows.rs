//! Checks that run on the Windows CI runner. The runner is an administrator,
//! not LocalSystem, so the pipe must refuse it. Run as LocalSystem, the same
//! test also checks the client's process id.
#![cfg(windows)]

use std::io::ErrorKind;

use devicemesh_winsession::{client_session_and_pid, pipe_server, sessions};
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
