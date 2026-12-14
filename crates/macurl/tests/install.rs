//! `install` on the main thread, as the viewer calls it. objc2 checks the types of each message
//! it sends when `debug_assertions` are on, so this catches a wrong signature on macOS CI.
//! No test harness: the harness runs tests on other threads, where `install` does nothing.

fn main() {
    #[cfg(target_os = "macos")]
    devicemesh_macurl::install(|link| println!("{link}"));
}
