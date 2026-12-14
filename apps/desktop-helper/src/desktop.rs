//! Which desktop a stream captures and sends input to (ADR 0027, Decisions 2 and 8).
//!
//! A Windows session has more than one desktop. Programs of the signed-in user run on `Default`;
//! the sign-in screen, the lock screen, UAC prompts and Ctrl+Alt+Del show on `Winlogon`, the secure
//! desktop. Screen capture (GDI) and `SendInput` act on the calling thread's desktop, so the
//! stream thread follows the desktop that takes input before each capture and each input event
//! (`devicemesh_winsession::InputDesktop`). Linux (X11) and macOS have one desktop per session:
//! [`Fixed`].
//!
//! Consent: with `ask` only the user's desktop is shared. The secure desktop, like the sign-in
//! screen, has nobody who can answer the dialog and does not show the indicator, so the stream
//! ends with `End(SignInNotAllowed)` before any capture or input there. With `allow` every input
//! desktop is shared.

use devicemesh_protocol::Consent;

/// The kind of desktop that takes input now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopKind {
    /// The signed-in user's desktop (Windows `Default`, and the only desktop on other OSes).
    User,
    /// Any other desktop: on Windows `Winlogon` (sign-in, lock screen, UAC prompts, Ctrl+Alt+Del),
    /// a secure screen saver, or a desktop a program made for itself.
    Other,
}

/// Keeps the calling thread on the desktop that takes input. Made on the stream thread and used
/// only there.
pub trait Desktop {
    /// Move the calling thread to the desktop that takes input now, if it changed, and say which
    /// kind it is. On `Err` the thread stays on its desktop.
    fn follow(&mut self) -> Result<DesktopKind, String>;
}

/// One desktop for the whole session: Linux, macOS, and tests.
pub struct Fixed;

impl Desktop for Fixed {
    fn follow(&mut self) -> Result<DesktopKind, String> {
        Ok(DesktopKind::User)
    }
}

/// Whether a stream with this consent setting may capture and send input to a desktop of this
/// kind (ADR 0027, Decision 8).
pub fn may_share(consent: Consent, kind: DesktopKind) -> bool {
    !consent.is_ask() || kind == DesktopKind::User
}

/// A desktop that tests switch by hand.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Answers each follow with the kind (or error) set last; clones share it.
    #[derive(Clone)]
    pub struct FakeDesktop(Arc<Mutex<(Result<DesktopKind, String>, usize)>>);

    impl FakeDesktop {
        pub fn new(now: Result<DesktopKind, String>) -> Self {
            Self(Arc::new(Mutex::new((now, 0))))
        }

        /// What the next follows answer.
        pub fn set(&self, now: Result<DesktopKind, String>) {
            if let Ok(mut state) = self.0.lock() {
                state.0 = now;
            }
        }

        /// How often the stream followed the input desktop.
        pub fn follows(&self) -> usize {
            self.0.lock().map(|s| s.1).unwrap_or(0)
        }
    }

    impl Desktop for FakeDesktop {
        fn follow(&mut self) -> Result<DesktopKind, String> {
            let mut state = self.0.lock().map_err(|e| e.to_string())?;
            state.1 += 1;
            state.0.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_shares_only_the_users_desktop_and_allow_shares_every_one() {
        assert!(may_share(Consent::Ask, DesktopKind::User));
        assert!(!may_share(Consent::Ask, DesktopKind::Other));
        assert!(may_share(Consent::Allow, DesktopKind::User));
        assert!(may_share(Consent::Allow, DesktopKind::Other));
    }

    #[test]
    fn a_fixed_desktop_is_always_the_users() {
        assert_eq!(Fixed.follow(), Ok(DesktopKind::User));
    }
}
