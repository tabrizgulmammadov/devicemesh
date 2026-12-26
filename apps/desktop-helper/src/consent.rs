//! The consent dialog and the session indicator (ADR 0026, Decision 6).
//!
//! Before the first frame of a stream the helper asks the person at the device, unless the
//! device's own setting is `allow`: "The owner wants to view this screen" or "… control this
//! computer", with Allow and Deny. No answer in [`ASK_WAIT`] is a no. While a stream runs, the
//! indicator shows with Stop, whatever the setting. Stop, or closing the indicator, ends the
//! stream with `End(StoppedAtDevice)`. No frame is sent before the indicator is up.
//!
//! The stream loop uses the traits [`ConsentDialog`] and [`Indicator`]; `ui` has the real
//! windows, [`testing`] the fakes.

use devicemesh_protocol::DesktopMode;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// No answer within this time denies the session.
pub const ASK_WAIT: Duration = Duration::from_secs(30);
/// The indicator must be on the screen within this time, or the stream ends.
pub const SHOW_WAIT: Duration = Duration::from_secs(10);

/// The person's answer in the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
}

/// The answer, or why the dialog could not be shown.
pub type AnswerFuture = Pin<Box<dyn Future<Output = Result<Answer, String>> + Send>>;

/// The indicator once it is on the screen, or why it is not.
pub type ShowFuture = Pin<Box<dyn Future<Output = Result<Showing, String>> + Send>>;

/// Asks the person at the device.
pub trait ConsentDialog: Send + Sync {
    /// Show the dialog for `mode`. The stream drops the future when it stops waiting (after
    /// [`ASK_WAIT`], or when the agent closes the stream); the dialog must close then.
    fn ask(&self, mode: DesktopMode) -> AnswerFuture;
    /// The same dialog with another question: a file from the owner (`file_put`).
    fn ask_text(&self, text: String) -> AnswerFuture;
    /// A short note that closes by itself, for example that a file arrived. Nothing waits on it.
    fn notify(&self, _text: String) {}
}

/// Shows that a session runs, with Stop.
pub trait Indicator: Send + Sync {
    /// Show the indicator for `mode`. The future ends once it is on the screen. It stays until
    /// the [`Showing`] is dropped.
    fn show(&self, mode: DesktopMode) -> ShowFuture;
}

/// An indicator on the screen. Dropping it takes the indicator away.
pub struct Showing {
    stop: oneshot::Receiver<()>,
    _hide: Box<dyn Send>,
}

impl Showing {
    /// `stop` gets a value, or is dropped, when the person presses Stop or the indicator goes
    /// away for any other reason. `hide` is held until the stream ends; dropping it must take
    /// the indicator away.
    pub fn new(stop: oneshot::Receiver<()>, hide: Box<dyn Send>) -> Self {
        Self { stop, _hide: hide }
    }

    /// Ends when the person pressed Stop, or the indicator went away. Safe in `select!`.
    pub async fn stopped(&mut self) {
        let _ = (&mut self.stop).await;
    }
}

/// The dialog and the indicator of this helper.
#[derive(Clone)]
pub struct Ui {
    pub dialog: Arc<dyn ConsentDialog>,
    pub indicator: Arc<dyn Indicator>,
}

/// The dialog's question.
pub fn question(mode: DesktopMode) -> &'static str {
    match mode {
        DesktopMode::View => "The owner wants to view this screen.",
        DesktopMode::Control => "The owner wants to control this computer.",
    }
}

/// The indicator's text: who, and in which mode.
pub fn indicator_text(mode: DesktopMode) -> &'static str {
    match mode {
        DesktopMode::View => "Remote session: the owner is viewing this screen.",
        DesktopMode::Control => "Remote session: the owner is controlling this computer.",
    }
}

/// Fakes for tests, here and in other crates.
#[doc(hidden)]
pub mod testing {
    use super::*;
    use std::sync::Mutex;

    /// What the fake dialog does.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Script {
        Answer(Answer),
        /// Answers after a while.
        After(Duration, Answer),
        /// Never answers, like a person who is away.
        Silent,
        /// The dialog cannot be shown.
        Fail,
    }

    /// A dialog that answers by script and records each question.
    pub struct FakeDialog {
        script: Script,
        asked: Mutex<Vec<DesktopMode>>,
        /// The questions of [`ConsentDialog::ask_text`].
        texts: Mutex<Vec<String>>,
        /// The notes of [`ConsentDialog::notify`].
        notes: Mutex<Vec<String>>,
        /// Number of open dialogs: a dropped question closes its dialog.
        open: Arc<Mutex<usize>>,
    }

    impl FakeDialog {
        pub fn new(script: Script) -> Arc<Self> {
            Arc::new(Self {
                script,
                asked: Mutex::new(Vec::new()),
                texts: Mutex::new(Vec::new()),
                notes: Mutex::new(Vec::new()),
                open: Arc::new(Mutex::new(0)),
            })
        }

        pub fn asked(&self) -> Vec<DesktopMode> {
            self.asked.lock().map(|a| a.clone()).unwrap_or_default()
        }

        pub fn texts(&self) -> Vec<String> {
            self.texts.lock().map(|a| a.clone()).unwrap_or_default()
        }

        pub fn notes(&self) -> Vec<String> {
            self.notes.lock().map(|a| a.clone()).unwrap_or_default()
        }

        pub fn open(&self) -> usize {
            self.open.lock().map(|n| *n).unwrap_or(0)
        }
    }

    /// Counts an open dialog until it is dropped.
    struct OpenDialog(Arc<Mutex<usize>>);

    impl OpenDialog {
        fn new(open: &Arc<Mutex<usize>>) -> Self {
            if let Ok(mut n) = open.lock() {
                *n += 1;
            }
            Self(open.clone())
        }
    }

    impl Drop for OpenDialog {
        fn drop(&mut self) {
            if let Ok(mut n) = self.0.lock() {
                *n -= 1;
            }
        }
    }

    impl ConsentDialog for FakeDialog {
        fn ask(&self, mode: DesktopMode) -> AnswerFuture {
            if let Ok(mut a) = self.asked.lock() {
                a.push(mode);
            }
            self.answer()
        }

        fn ask_text(&self, text: String) -> AnswerFuture {
            if let Ok(mut a) = self.texts.lock() {
                a.push(text);
            }
            self.answer()
        }

        fn notify(&self, text: String) {
            if let Ok(mut a) = self.notes.lock() {
                a.push(text);
            }
        }
    }

    impl FakeDialog {
        fn answer(&self) -> AnswerFuture {
            let script = self.script;
            let dialog = OpenDialog::new(&self.open);
            Box::pin(async move {
                let _dialog = dialog;
                match script {
                    Script::Answer(a) => Ok(a),
                    Script::After(wait, a) => {
                        tokio::time::sleep(wait).await;
                        Ok(a)
                    }
                    Script::Silent => std::future::pending().await,
                    Script::Fail => Err("no display".into()),
                }
            })
        }
    }

    /// An indicator whose Stop a test can press. It records each mode it showed and whether it
    /// is on the screen now.
    #[derive(Default)]
    pub struct FakeIndicator {
        state: Arc<Mutex<IndicatorState>>,
        fail: bool,
    }

    #[derive(Default)]
    struct IndicatorState {
        shown: Vec<DesktopMode>,
        visible: bool,
        stop: Option<oneshot::Sender<()>>,
    }

    /// Takes the fake indicator away when dropped.
    struct Hide(Arc<Mutex<IndicatorState>>);

    impl Drop for Hide {
        fn drop(&mut self) {
            if let Ok(mut s) = self.0.lock() {
                s.visible = false;
                s.stop = None;
            }
        }
    }

    impl FakeIndicator {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        /// An indicator that cannot be shown.
        pub fn failing() -> Arc<Self> {
            Arc::new(Self {
                fail: true,
                ..Self::default()
            })
        }

        pub fn shown(&self) -> Vec<DesktopMode> {
            self.state
                .lock()
                .map(|s| s.shown.clone())
                .unwrap_or_default()
        }

        pub fn visible(&self) -> bool {
            self.state.lock().map(|s| s.visible).unwrap_or(false)
        }

        /// The person presses Stop.
        pub fn press_stop(&self) {
            if let Ok(mut s) = self.state.lock()
                && let Some(stop) = s.stop.take()
            {
                let _ = stop.send(());
            }
        }
    }

    impl Indicator for FakeIndicator {
        fn show(&self, mode: DesktopMode) -> ShowFuture {
            if self.fail {
                return Box::pin(async { Err("no display".to_owned()) });
            }
            let (tx, rx) = oneshot::channel();
            if let Ok(mut s) = self.state.lock() {
                s.shown.push(mode);
                s.visible = true;
                s.stop = Some(tx);
            }
            let hide = Hide(self.state.clone());
            Box::pin(async move { Ok(Showing::new(rx, Box::new(hide))) })
        }
    }

    /// A dialog that answers `answer` and a working indicator.
    pub fn ui(answer: Script) -> (Ui, Arc<FakeDialog>, Arc<FakeIndicator>) {
        let dialog = FakeDialog::new(answer);
        let indicator = FakeIndicator::new();
        (
            Ui {
                dialog: dialog.clone(),
                indicator: indicator.clone(),
            },
            dialog,
            indicator,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wording_names_the_mode() {
        assert_eq!(
            question(DesktopMode::View),
            "The owner wants to view this screen."
        );
        assert_eq!(
            question(DesktopMode::Control),
            "The owner wants to control this computer."
        );
        assert!(indicator_text(DesktopMode::View).contains("viewing"));
        assert!(indicator_text(DesktopMode::Control).contains("controlling"));
    }
}
