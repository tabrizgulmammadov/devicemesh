//! Consent on Wayland (ADR 0028, "Consent (ADR 0026 Decision 6) on Wayland", "What unattended
//! means on Wayland", Decision 6): the rules, with the portal, the dialog, the token file and
//! logind's `LockedHint` behind traits, so they are tested without a desktop. The Wayland program
//! implements [`Portal`] with `ashpd` and [`LockedHint`] with a logind D-Bus read.
//!
//! - `ask` (default): the stored portal token is deleted and never used. If logind says the
//!   session is locked, the stream ends with `End(SignInNotAllowed)` before any dialog. Then our
//!   dialog (Allow, Deny, Deny after 30 s), then the portal's own dialog with `persist_mode = 0`.
//!   A token the portal returns anyway is dropped, not stored.
//! - `allow`: no dialog of ours and no lock rule (the same as the Windows lock screen with
//!   `allow`). The stored token, if any, is taken out of its file and passed with
//!   `persist_mode = 2`; the token the portal returns is stored for the next session. A token
//!   works once, so it is deleted before the portal sees it, whatever happens next.
//! - The portal's answer: Cancel ends with `End(DeniedAtDevice)`; no answer within
//!   [`PORTAL_WAIT`] ends with `End(NotAnswered)` and drops the start, which closes the portal
//!   session. A refused token makes the portal prompt again ("the user will be prompted
//!   normally"), so with nobody at the device an `allow` session ends with `NotAnswered`. No
//!   portal, no interface for the mode (`control` on wlroots, which has no RemoteDesktop portal),
//!   or a portal that fails to start ends with `End(NoPortal)`.
//! - `LockedHint` while a stream runs: [`SessionLock`] turns it into a [`Desktop`], so the stream
//!   loop's existing rule ([`crate::desktop::may_share`]) ends an `ask` stream with
//!   `End(SignInNotAllowed)` when the session locks. A `LockedHint` that cannot be read counts as
//!   locked: with `ask` the session ends (the safer choice, since nobody may be at the screen),
//!   with `allow` nothing changes.

use crate::consent::{ASK_WAIT, Answer, ConsentDialog};
use crate::desktop::{Desktop, DesktopKind, may_share};
use crate::log;
use crate::restore_token::{Loaded, TokenStore};
use devicemesh_protocol::{Consent, DesktopMode, EndReason};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// How long the portal dialog may wait for the person at the device, as our own dialog.
pub const PORTAL_WAIT: Duration = ASK_WAIT;

/// The portal's `persist_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistMode {
    /// 0: nothing is remembered. Used with `ask`.
    DoNot,
    /// 2: remembered until the person revokes it. Used with `allow`.
    UntilRevoked,
}

impl PersistMode {
    /// The value the portal's `SelectDevices` and `SelectSources` take.
    pub fn portal_value(self) -> u32 {
        match self {
            PersistMode::DoNot => 0,
            PersistMode::UntilRevoked => 2,
        }
    }
}

/// What the Wayland program asks the portal for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `View`: ScreenCast only. `Control`: RemoteDesktop with keyboard and pointer, plus ScreenCast
    /// sources on the same session (ADR 0028, Decision 2).
    pub mode: DesktopMode,
    pub persist: PersistMode,
    /// Only with `allow`.
    pub restore_token: Option<String>,
}

/// A started portal session.
#[derive(Debug)]
pub struct Started<S> {
    pub session: S,
    /// The token `Start` returned, if any.
    pub restore_token: Option<String>,
}

/// Why a portal session did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortalError {
    /// No portal on the session bus, or no interface for this mode.
    Unavailable(String),
    /// The person pressed Cancel in the portal dialog.
    Cancelled,
    /// Any other failure of the portal calls.
    Failed(String),
}

/// The start of a portal session, up to and including `Start`.
pub type StartFuture<S> = Pin<Box<dyn Future<Output = Result<Started<S>, PortalError>> + Send>>;

/// The desktop's portal.
pub trait Portal {
    /// What a started session holds (the portal session and its streams).
    type Session: Send;
    /// Create the session, select devices and sources, and call `Start` (which may show the
    /// portal dialog). Dropping the future before it ends must close the portal session.
    fn start(&self, request: Request) -> StartFuture<Self::Session>;
}

/// logind's `LockedHint` of this session.
pub trait LockedHint: Send {
    fn locked(&mut self) -> Result<bool, String>;
}

/// Why the stream ends instead of starting: the end reason for the viewer and a line for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: EndReason,
    pub why: String,
}

impl Refused {
    fn new(reason: EndReason, why: impl Into<String>) -> Self {
        Self {
            reason,
            why: why.into(),
        }
    }
}

/// The desktop kind for a `LockedHint` read: unlocked is the user's desktop; locked, or a read
/// that failed, is not.
pub fn lock_kind(locked: Result<bool, String>) -> DesktopKind {
    match locked {
        Ok(false) => DesktopKind::User,
        Ok(true) | Err(_) => DesktopKind::Other,
    }
}

/// A session's lock state as the stream loop's [`Desktop`]: the loop checks it before each
/// capture and input event and ends an `ask` stream when the session is locked.
pub struct SessionLock<L> {
    hint: L,
    logged: bool,
}

impl<L: LockedHint> SessionLock<L> {
    pub fn new(hint: L) -> Self {
        Self {
            hint,
            logged: false,
        }
    }
}

impl<L: LockedHint> Desktop for SessionLock<L> {
    fn follow(&mut self) -> Result<DesktopKind, String> {
        let locked = self.hint.locked();
        if let Err(e) = &locked
            && !self.logged
        {
            self.logged = true;
            log(&format!("LockedHint: {e}; counted as locked"));
        }
        Ok(lock_kind(locked))
    }
}

/// The portal request for a consent setting. The token is used only with `allow`.
pub fn request_for(consent: Consent, mode: DesktopMode, token: Option<String>) -> Request {
    match consent {
        Consent::Ask => Request {
            mode,
            persist: PersistMode::DoNot,
            restore_token: None,
        },
        Consent::Allow => Request {
            mode,
            persist: PersistMode::UntilRevoked,
            restore_token: token,
        },
    }
}

/// The whole consent sequence of one stream: the lock rule, our dialog with `ask`, then the
/// portal. A stream loop that shows our dialog itself (dropping input while it asks) calls
/// [`lock_rule`] and [`portal_step`] instead.
pub async fn open<P: Portal>(
    consent: Consent,
    mode: DesktopMode,
    lock: &mut dyn LockedHint,
    dialog: &dyn ConsentDialog,
    tokens: &dyn TokenStore,
    portal: &P,
) -> Result<Started<P::Session>, Refused> {
    if consent.is_ask() {
        forget(tokens);
    }
    lock_rule(consent, lock)?;
    if consent.is_ask() {
        match tokio::time::timeout(ASK_WAIT, dialog.ask(mode)).await {
            Ok(Ok(Answer::Allow)) => {}
            Ok(Ok(Answer::Deny)) => {
                return Err(Refused::new(
                    EndReason::DeniedAtDevice,
                    "the person at the device pressed Deny",
                ));
            }
            Ok(Err(e)) => {
                return Err(Refused::new(
                    EndReason::NotAnswered,
                    format!("consent dialog: {e}"),
                ));
            }
            Err(_) => {
                return Err(Refused::new(
                    EndReason::NotAnswered,
                    "nobody answered the consent dialog within 30 s",
                ));
            }
        }
    }
    portal_step(consent, mode, tokens, portal).await
}

/// With `ask`, a locked session (or one whose lock state cannot be read) is not shared.
pub fn lock_rule(consent: Consent, lock: &mut dyn LockedHint) -> Result<(), Refused> {
    if !consent.is_ask() {
        return Ok(());
    }
    let locked = lock.locked();
    if may_share(consent, lock_kind(locked.clone())) {
        return Ok(());
    }
    Err(Refused::new(
        EndReason::SignInNotAllowed,
        match locked {
            Ok(_) => "the session is locked".to_owned(),
            Err(e) => format!("LockedHint: {e}; counted as locked"),
        },
    ))
}

/// The portal part, after our dialog: the token rules and the portal's answer.
pub async fn portal_step<P: Portal>(
    consent: Consent,
    mode: DesktopMode,
    tokens: &dyn TokenStore,
    portal: &P,
) -> Result<Started<P::Session>, Refused> {
    let token = match consent {
        Consent::Ask => {
            forget(tokens);
            None
        }
        Consent::Allow => take(tokens),
    };
    let request = request_for(consent, mode, token);
    let started = match tokio::time::timeout(PORTAL_WAIT, portal.start(request)).await {
        Ok(Ok(started)) => started,
        Ok(Err(PortalError::Cancelled)) => {
            return Err(Refused::new(
                EndReason::DeniedAtDevice,
                "the person at the device cancelled the portal dialog",
            ));
        }
        Ok(Err(PortalError::Unavailable(e))) => {
            return Err(Refused::new(EndReason::NoPortal, format!("portal: {e}")));
        }
        Ok(Err(PortalError::Failed(e))) => {
            return Err(Refused::new(
                EndReason::NoPortal,
                format!("portal start: {e}"),
            ));
        }
        Err(_) => {
            return Err(Refused::new(
                EndReason::NotAnswered,
                "nobody answered the portal dialog within 30 s",
            ));
        }
    };
    match (consent, &started.restore_token) {
        (Consent::Allow, Some(token)) => {
            if let Err(e) = tokens.store(token) {
                log(&format!(
                    "portal token: {e}; the next session asks in the portal dialog"
                ));
            }
        }
        (Consent::Ask, Some(_)) => {
            log("the portal returned a restore token with persist_mode 0; not kept");
        }
        (_, None) => {}
    }
    Ok(started)
}

/// The stored token, deleted from its file: it works once.
fn take(tokens: &dyn TokenStore) -> Option<String> {
    let loaded = tokens.load();
    if !matches!(loaded, Loaded::Missing) {
        forget(tokens);
    }
    match loaded {
        Loaded::Token(token) => Some(token),
        Loaded::Missing => None,
        Loaded::Refused(why) => {
            log(&format!("portal token refused and deleted: {why}"));
            None
        }
    }
}

fn forget(tokens: &dyn TokenStore) {
    if let Err(e) = tokens.delete() {
        log(&format!("portal token: {e}"));
    }
}

/// Fakes for tests, here and in the Wayland program.
#[doc(hidden)]
pub mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What the person at the device does in the portal dialog.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Prompt {
        /// Approves; the portal returns this token (or none).
        Approve(Option<String>),
        Cancel,
        /// Nobody answers.
        Silent,
    }

    /// What the fake portal does.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Behaviour {
        /// A desktop with the portal: a request with `valid_token` starts at once and returns
        /// `next_token`; any other request shows the dialog and gets `prompt`.
        Desktop {
            valid_token: Option<String>,
            next_token: Option<String>,
            prompt: Prompt,
        },
        Unavailable,
        Fails,
    }

    /// A portal that records each request and counts open sessions.
    pub struct FakePortal {
        behaviour: Behaviour,
        requests: Mutex<Vec<Request>>,
        open: Arc<Mutex<usize>>,
        prompts: Mutex<usize>,
    }

    impl FakePortal {
        pub fn new(behaviour: Behaviour) -> Self {
            Self {
                behaviour,
                requests: Mutex::new(Vec::new()),
                open: Arc::new(Mutex::new(0)),
                prompts: Mutex::new(0),
            }
        }

        /// A desktop with no stored grant: every request prompts.
        pub fn prompting(prompt: Prompt) -> Self {
            Self::new(Behaviour::Desktop {
                valid_token: None,
                next_token: None,
                prompt,
            })
        }

        pub fn requests(&self) -> Vec<Request> {
            self.requests.lock().map(|r| r.clone()).unwrap_or_default()
        }

        /// Portal sessions whose start is still running (a dropped start closes its session).
        pub fn open(&self) -> usize {
            self.open.lock().map(|n| *n).unwrap_or(0)
        }

        /// How often the portal dialog showed.
        pub fn prompts(&self) -> usize {
            self.prompts.lock().map(|n| *n).unwrap_or(0)
        }
    }

    struct OpenSession(Arc<Mutex<usize>>);

    impl Drop for OpenSession {
        fn drop(&mut self) {
            if let Ok(mut n) = self.0.lock() {
                *n -= 1;
            }
        }
    }

    impl Portal for FakePortal {
        type Session = DesktopMode;

        fn start(&self, request: Request) -> StartFuture<DesktopMode> {
            if let Ok(mut r) = self.requests.lock() {
                r.push(request.clone());
            }
            let (valid_token, next_token, prompt) = match &self.behaviour {
                Behaviour::Unavailable => {
                    return Box::pin(async {
                        Err(PortalError::Unavailable(
                            "No such interface \"org.freedesktop.portal.RemoteDesktop\"".into(),
                        ))
                    });
                }
                Behaviour::Fails => {
                    return Box::pin(async { Err(PortalError::Failed("response 2".into())) });
                }
                Behaviour::Desktop {
                    valid_token,
                    next_token,
                    prompt,
                } => (valid_token.clone(), next_token.clone(), prompt.clone()),
            };
            if let Ok(mut n) = self.open.lock() {
                *n += 1;
            }
            let session = OpenSession(self.open.clone());
            let restored = request.restore_token.is_some() && request.restore_token == valid_token;
            if !restored && let Ok(mut n) = self.prompts.lock() {
                *n += 1;
            }
            let mode = request.mode;
            Box::pin(async move {
                let _session = session;
                if restored {
                    return Ok(Started {
                        session: mode,
                        restore_token: next_token,
                    });
                }
                match prompt {
                    Prompt::Approve(token) => Ok(Started {
                        session: mode,
                        restore_token: token,
                    }),
                    Prompt::Cancel => Err(PortalError::Cancelled),
                    Prompt::Silent => std::future::pending().await,
                }
            })
        }
    }

    /// A token store in memory that records its calls.
    #[derive(Default)]
    pub struct MemoryTokens {
        state: Mutex<TokenState>,
    }

    #[derive(Default)]
    struct TokenState {
        token: Option<String>,
        /// The next load refuses the file.
        refuse: bool,
        fail_store: bool,
        deletes: usize,
    }

    impl MemoryTokens {
        pub fn holding(token: &str) -> Self {
            let tokens = Self::default();
            if let Ok(mut s) = tokens.state.lock() {
                s.token = Some(token.into());
            }
            tokens
        }

        /// A file that is there but fails the checks.
        pub fn refused() -> Self {
            let tokens = Self::holding("unsafe");
            if let Ok(mut s) = tokens.state.lock() {
                s.refuse = true;
            }
            tokens
        }

        /// Storing fails, like a full disk.
        pub fn failing_store(self) -> Self {
            if let Ok(mut s) = self.state.lock() {
                s.fail_store = true;
            }
            self
        }

        pub fn token(&self) -> Option<String> {
            self.state.lock().ok().and_then(|s| s.token.clone())
        }

        pub fn deletes(&self) -> usize {
            self.state.lock().map(|s| s.deletes).unwrap_or(0)
        }
    }

    impl TokenStore for MemoryTokens {
        fn load(&self) -> Loaded {
            let Ok(s) = self.state.lock() else {
                return Loaded::Refused("poisoned".into());
            };
            match (&s.token, s.refuse) {
                (None, _) => Loaded::Missing,
                (Some(_), true) => Loaded::Refused("mode 644: other users have access".into()),
                (Some(t), false) => Loaded::Token(t.clone()),
            }
        }

        fn store(&self, token: &str) -> Result<(), String> {
            let mut s = self.state.lock().map_err(|e| e.to_string())?;
            if s.fail_store {
                return Err("no space left on device".into());
            }
            s.token = Some(token.into());
            s.refuse = false;
            Ok(())
        }

        fn delete(&self) -> Result<(), String> {
            let mut s = self.state.lock().map_err(|e| e.to_string())?;
            s.token = None;
            s.refuse = false;
            s.deletes += 1;
            Ok(())
        }
    }

    /// A `LockedHint` that answers what a test sets.
    pub struct FakeLock(pub Result<bool, String>);

    impl LockedHint for FakeLock {
        fn locked(&mut self) -> Result<bool, String> {
            self.0.clone()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::consent::testing::{FakeDialog, Script};
    use std::time::Duration;

    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    const NEW: &str = "22222222-2222-2222-2222-222222222222";

    fn unlocked() -> FakeLock {
        FakeLock(Ok(false))
    }

    async fn run(
        consent: Consent,
        mode: DesktopMode,
        dialog: Script,
        tokens: &MemoryTokens,
        portal: &FakePortal,
    ) -> (Result<DesktopMode, Refused>, std::sync::Arc<FakeDialog>) {
        let dialog = FakeDialog::new(dialog);
        let result = open(consent, mode, &mut unlocked(), &*dialog, tokens, portal)
            .await
            .map(|s| s.session);
        (result, dialog)
    }

    fn reason<T>(result: Result<T, Refused>) -> EndReason {
        match result {
            Ok(_) => panic!("the stream started"),
            Err(refused) => refused.reason,
        }
    }

    #[test]
    fn persist_modes_are_the_portal_values() {
        assert_eq!(PersistMode::DoNot.portal_value(), 0);
        assert_eq!(PersistMode::UntilRevoked.portal_value(), 2);
        let ask = request_for(Consent::Ask, DesktopMode::View, Some(OLD.into()));
        assert_eq!(ask.persist, PersistMode::DoNot);
        assert_eq!(ask.restore_token, None, "ask never passes a token");
        let allow = request_for(Consent::Allow, DesktopMode::Control, Some(OLD.into()));
        assert_eq!(allow.persist, PersistMode::UntilRevoked);
        assert_eq!(allow.restore_token.as_deref(), Some(OLD));
        assert_eq!(allow.mode, DesktopMode::Control);
    }

    #[tokio::test]
    async fn ask_shows_our_dialog_then_the_portal_dialog_without_persisting() {
        for mode in [DesktopMode::View, DesktopMode::Control] {
            let tokens = MemoryTokens::default();
            let portal = FakePortal::prompting(Prompt::Approve(None));
            let (result, dialog) = run(
                Consent::Ask,
                mode,
                Script::Answer(Answer::Allow),
                &tokens,
                &portal,
            )
            .await;
            assert_eq!(result, Ok(mode));
            assert_eq!(dialog.asked(), vec![mode]);
            assert_eq!(
                portal.requests(),
                vec![Request {
                    mode,
                    persist: PersistMode::DoNot,
                    restore_token: None
                }]
            );
            assert_eq!(portal.prompts(), 1);
        }
    }

    #[tokio::test]
    async fn ask_then_deny_in_our_dialog_never_reaches_the_portal() {
        let tokens = MemoryTokens::default();
        let portal = FakePortal::prompting(Prompt::Approve(None));
        let (result, _) = run(
            Consent::Ask,
            DesktopMode::Control,
            Script::Answer(Answer::Deny),
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(reason(result), EndReason::DeniedAtDevice);
        assert!(portal.requests().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_in_our_dialog_is_not_answered_and_closes_it() {
        let tokens = MemoryTokens::default();
        let portal = FakePortal::prompting(Prompt::Approve(None));
        let (result, dialog) = run(
            Consent::Ask,
            DesktopMode::View,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(reason(result), EndReason::NotAnswered);
        assert_eq!(dialog.open(), 0);
        assert!(portal.requests().is_empty());
        // A dialog that cannot show counts as no answer too.
        let (result, _) = run(
            Consent::Ask,
            DesktopMode::View,
            Script::Fail,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(reason(result), EndReason::NotAnswered);
    }

    #[tokio::test]
    async fn cancel_in_the_portal_dialog_is_denied_at_device() {
        for consent in [Consent::Ask, Consent::Allow] {
            let tokens = MemoryTokens::default();
            let portal = FakePortal::prompting(Prompt::Cancel);
            let (result, _) = run(
                consent,
                DesktopMode::Control,
                Script::Answer(Answer::Allow),
                &tokens,
                &portal,
            )
            .await;
            assert_eq!(reason(result), EndReason::DeniedAtDevice, "{consent:?}");
            assert_eq!(tokens.token(), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_in_the_portal_dialog_is_not_answered_and_closes_the_session() {
        for consent in [Consent::Ask, Consent::Allow] {
            let tokens = MemoryTokens::default();
            let portal = FakePortal::prompting(Prompt::Silent);
            let started = tokio::time::Instant::now();
            let (result, _) = run(
                consent,
                DesktopMode::View,
                Script::Answer(Answer::Allow),
                &tokens,
                &portal,
            )
            .await;
            assert_eq!(reason(result), EndReason::NotAnswered, "{consent:?}");
            assert_eq!(started.elapsed(), PORTAL_WAIT);
            assert_eq!(portal.open(), 0, "the portal session is closed");
        }
    }

    #[tokio::test]
    async fn ask_deletes_the_stored_token_and_never_uses_it() {
        // Even when the person denies in our dialog: the next stream deletes it.
        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::prompting(Prompt::Approve(None));
        let (result, _) = run(
            Consent::Ask,
            DesktopMode::View,
            Script::Answer(Answer::Deny),
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(reason(result), EndReason::DeniedAtDevice);
        assert_eq!(tokens.token(), None);

        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: Some(OLD.into()),
            next_token: Some(NEW.into()),
            prompt: Prompt::Approve(Some(NEW.into())),
        });
        let (result, _) = run(
            Consent::Ask,
            DesktopMode::Control,
            Script::Answer(Answer::Allow),
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::Control));
        assert_eq!(portal.requests()[0].restore_token, None);
        assert_eq!(portal.prompts(), 1, "the portal dialog shows with ask");
        // A token the portal returns with persist_mode 0 (KDE before 6.6.6) is not kept.
        assert_eq!(tokens.token(), None);
    }

    #[tokio::test]
    async fn allow_skips_our_dialog_and_uses_then_replaces_the_token() {
        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: Some(OLD.into()),
            next_token: Some(NEW.into()),
            prompt: Prompt::Silent,
        });
        let (result, dialog) = run(
            Consent::Allow,
            DesktopMode::Control,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::Control));
        assert!(dialog.asked().is_empty());
        assert_eq!(
            portal.requests(),
            vec![Request {
                mode: DesktopMode::Control,
                persist: PersistMode::UntilRevoked,
                restore_token: Some(OLD.into()),
            }]
        );
        assert_eq!(portal.prompts(), 0, "restored without a prompt");
        assert_eq!(tokens.token().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn allow_without_a_token_prompts_once_and_stores_the_token() {
        let tokens = MemoryTokens::default();
        let portal = FakePortal::prompting(Prompt::Approve(Some(NEW.into())));
        let (result, _) = run(
            Consent::Allow,
            DesktopMode::View,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::View));
        assert_eq!(portal.requests()[0].restore_token, None);
        assert_eq!(portal.requests()[0].persist, PersistMode::UntilRevoked);
        assert_eq!(portal.prompts(), 1);
        assert_eq!(tokens.token().as_deref(), Some(NEW));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_token_prompts_and_with_nobody_there_is_not_answered() {
        // The desktop's grant was revoked: the old token no longer restores.
        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: None,
            next_token: None,
            prompt: Prompt::Silent,
        });
        let (result, _) = run(
            Consent::Allow,
            DesktopMode::Control,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(reason(result), EndReason::NotAnswered);
        assert_eq!(portal.requests()[0].restore_token.as_deref(), Some(OLD));
        assert_eq!(portal.prompts(), 1);
        assert_eq!(portal.open(), 0);
        // The spent token is gone; the next session prompts again.
        assert_eq!(tokens.token(), None);

        // Somebody approves the prompt this time: the new token is kept.
        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: None,
            next_token: None,
            prompt: Prompt::Approve(Some(NEW.into())),
        });
        let (result, _) = run(
            Consent::Allow,
            DesktopMode::Control,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::Control));
        assert_eq!(tokens.token().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn a_token_file_that_fails_the_checks_is_deleted_and_not_passed() {
        let tokens = MemoryTokens::refused();
        let portal = FakePortal::prompting(Prompt::Approve(Some(NEW.into())));
        let (result, _) = run(
            Consent::Allow,
            DesktopMode::View,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::View));
        assert_eq!(portal.requests()[0].restore_token, None);
        assert!(tokens.deletes() >= 1);
        assert_eq!(tokens.token().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn a_token_that_cannot_be_stored_does_not_stop_the_session() {
        let tokens = MemoryTokens::default().failing_store();
        let portal = FakePortal::prompting(Prompt::Approve(Some(NEW.into())));
        let (result, _) = run(
            Consent::Allow,
            DesktopMode::View,
            Script::Silent,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result, Ok(DesktopMode::View));
        assert_eq!(tokens.token(), None);
    }

    #[tokio::test]
    async fn no_portal_or_a_failed_start_ends_with_no_portal() {
        for behaviour in [Behaviour::Unavailable, Behaviour::Fails] {
            for consent in [Consent::Ask, Consent::Allow] {
                let tokens = MemoryTokens::default();
                let portal = FakePortal::new(behaviour.clone());
                let (result, _) = run(
                    consent,
                    DesktopMode::Control,
                    Script::Answer(Answer::Allow),
                    &tokens,
                    &portal,
                )
                .await;
                assert_eq!(reason(result), EndReason::NoPortal, "{behaviour:?}");
            }
        }
    }

    #[tokio::test]
    async fn ask_on_a_locked_session_ends_before_any_dialog() {
        for lock in [Ok(true), Err("no logind session".to_owned())] {
            let tokens = MemoryTokens::holding(OLD);
            let portal = FakePortal::prompting(Prompt::Approve(None));
            let dialog = FakeDialog::new(Script::Answer(Answer::Allow));
            let result = open(
                Consent::Ask,
                DesktopMode::View,
                &mut FakeLock(lock.clone()),
                &*dialog,
                &tokens,
                &portal,
            )
            .await;
            assert_eq!(reason(result), EndReason::SignInNotAllowed, "{lock:?}");
            assert!(dialog.asked().is_empty());
            assert!(portal.requests().is_empty());
            assert_eq!(tokens.token(), None, "ask still deletes the token");
        }
    }

    #[tokio::test]
    async fn allow_on_a_locked_session_goes_on() {
        let tokens = MemoryTokens::holding(OLD);
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: Some(OLD.into()),
            next_token: Some(NEW.into()),
            prompt: Prompt::Silent,
        });
        let dialog = FakeDialog::new(Script::Silent);
        let result = open(
            Consent::Allow,
            DesktopMode::View,
            &mut FakeLock(Ok(true)),
            &*dialog,
            &tokens,
            &portal,
        )
        .await;
        assert_eq!(result.map(|s| s.session), Ok(DesktopMode::View));
    }

    #[test]
    fn locked_hint_while_streaming_follows_the_desktop_rule() {
        assert_eq!(lock_kind(Ok(false)), DesktopKind::User);
        assert_eq!(lock_kind(Ok(true)), DesktopKind::Other);
        assert_eq!(lock_kind(Err("gone".into())), DesktopKind::Other);
        let mut lock = SessionLock::new(FakeLock(Ok(false)));
        assert_eq!(lock.follow(), Ok(DesktopKind::User));
        let mut lock = SessionLock::new(FakeLock(Ok(true)));
        let kind = lock.follow().unwrap();
        assert!(!may_share(Consent::Ask, kind));
        assert!(may_share(Consent::Allow, kind));
        let mut lock = SessionLock::new(FakeLock(Err("no reply".into())));
        assert_eq!(lock.follow(), Ok(DesktopKind::Other));
        assert_eq!(lock.follow(), Ok(DesktopKind::Other));
        assert!(lock_rule(Consent::Allow, &mut FakeLock(Ok(true))).is_ok());
        assert!(lock_rule(Consent::Ask, &mut FakeLock(Ok(false))).is_ok());
    }

    #[test]
    fn the_portal_waits_as_long_as_our_dialog() {
        assert_eq!(PORTAL_WAIT, Duration::from_secs(30));
    }
}
