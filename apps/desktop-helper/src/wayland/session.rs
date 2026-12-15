//! One portal session on a thread of its own (ADR 0028, Decision 2).
//!
//! The stream opens it when the agent starts the stream ([`open`]) and holds the command
//! sender. The thread answers once with what the portal granted, then sends each input event to
//! the portal in order, and ends the portal session when the sender is dropped: at the end of the
//! stream, or while the desktop's dialog still shows when the agent closed the stream first.
//! Input never waits for D-Bus on the stream's thread, and the stream's runtime never blocks on
//! the dialog.

use super::portal::{Ashpd, Command, Granted, Portal, Refusal, Request};
use crate::log;
use tokio::sync::{mpsc, oneshot};

/// Sends input to the portal session; dropping it ends the session.
pub type Commands = mpsc::UnboundedSender<Command>;

type Reply = oneshot::Sender<Result<Granted, Refusal>>;

/// Open a portal session for `request` on its own thread.
pub async fn open(request: Request) -> Result<(Granted, Commands), Refusal> {
    let (commands, rx) = mpsc::unbounded_channel();
    let (reply, granted) = oneshot::channel();
    std::thread::Builder::new()
        .name("portal".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = reply.send(Err(Refusal::Failed(format!("portal runtime: {e}"))));
                    return;
                }
            };
            runtime.block_on(serve(Ashpd::default(), &request, reply, rx));
        })
        .map_err(|e| Refusal::Failed(format!("portal thread: {e}")))?;
    match granted.await {
        Ok(Ok(granted)) => Ok((granted, commands)),
        Ok(Err(refusal)) => Err(refusal),
        Err(_) => Err(Refusal::Failed("the portal thread stopped".into())),
    }
}

/// How the start ended.
enum Started {
    Done(Result<Granted, Refusal>),
    /// The stream is gone: nobody waits for the answer.
    Abandoned,
}

/// Start the session, answer on `reply`, then serve input until `commands` closes; the portal
/// session is closed in every case.
pub(crate) async fn serve<P: Portal>(
    mut portal: P,
    request: &Request,
    reply: Reply,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let started = tokio::select! {
        result = portal.start(request) => Started::Done(result),
        () = closed(&mut commands) => Started::Abandoned,
    };
    match started {
        Started::Done(Ok(granted)) => {
            if reply.send(Ok(granted)).is_ok() {
                let mut failures = 0u64;
                while let Some(command) = commands.recv().await {
                    if let Err(e) = portal.input(command).await {
                        // The first failure and then one in a hundred: input comes many times a
                        // second.
                        if failures.is_multiple_of(100) {
                            log(&e);
                        }
                        failures += 1;
                    }
                }
            }
        }
        Started::Done(Err(refusal)) => {
            let _ = reply.send(Err(refusal));
        }
        Started::Abandoned => log("portal: the stream ended while the desktop's dialog showed"),
    }
    portal.close().await;
}

/// Returns when every sender is gone. Input before the session started is dropped, as the
/// stream drops input while a dialog shows.
async fn closed(commands: &mut mpsc::UnboundedReceiver<Command>) {
    while commands.recv().await.is_some() {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::wayland::PortalStream;
    use crate::wayland::portal::{Persist, Scroll};
    use devicemesh_protocol::DesktopMode;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Debug, PartialEq)]
    enum Call {
        Start(DesktopMode),
        Input(Command),
        Close,
    }

    /// Records its calls; `start` answers with `answer`, or waits forever when it is `None`.
    #[derive(Clone)]
    struct Fake {
        calls: Arc<Mutex<Vec<Call>>>,
        answer: Option<Result<(), Refusal>>,
    }

    impl Fake {
        fn new(answer: Option<Result<(), Refusal>>) -> Self {
            Self {
                calls: Arc::default(),
                answer,
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Portal for Fake {
        async fn start(&mut self, request: &Request) -> Result<Granted, Refusal> {
            self.calls.lock().unwrap().push(Call::Start(request.mode));
            match self.answer.clone() {
                None => std::future::pending().await,
                Some(Err(r)) => Err(r),
                Some(Ok(())) => {
                    let (remote, _) = std::os::unix::net::UnixStream::pair().unwrap();
                    Ok(Granted {
                        streams: vec![PortalStream {
                            node: 44,
                            position: Some((0, 0)),
                            size: Some((800, 600)),
                        }],
                        remote: remote.into(),
                        restore_token: None,
                    })
                }
            }
        }

        async fn input(&mut self, command: Command) -> Result<(), String> {
            self.calls.lock().unwrap().push(Call::Input(command));
            Ok(())
        }

        async fn close(&mut self) {
            self.calls.lock().unwrap().push(Call::Close);
        }
    }

    fn request(mode: DesktopMode) -> Request {
        Request {
            mode,
            persist: Persist::default(),
        }
    }

    #[tokio::test]
    async fn input_goes_to_the_portal_in_order_and_the_session_closes_with_the_stream() {
        let fake = Fake::new(Some(Ok(())));
        let (tx, rx) = mpsc::unbounded_channel();
        let (reply, granted) = oneshot::channel();
        let request = request(DesktopMode::Control);
        let thread = serve(fake.clone(), &request, reply, rx);
        let stream = async {
            let granted = granted.await.unwrap().unwrap();
            assert_eq!(granted.streams[0].node, 44);
            let move_to = Command::Pointer {
                node: 44,
                x: 1.0,
                y: 2.0,
            };
            tx.send(move_to).unwrap();
            tx.send(Command::Wheel {
                axis: Scroll::Vertical,
                steps: -1,
            })
            .unwrap();
            drop(tx);
        };
        tokio::join!(thread, stream);
        assert_eq!(
            fake.calls(),
            vec![
                Call::Start(DesktopMode::Control),
                Call::Input(Command::Pointer {
                    node: 44,
                    x: 1.0,
                    y: 2.0
                }),
                Call::Input(Command::Wheel {
                    axis: Scroll::Vertical,
                    steps: -1
                }),
                Call::Close,
            ]
        );
    }

    #[tokio::test]
    async fn a_refusal_reaches_the_stream_and_the_session_closes() {
        let fake = Fake::new(Some(Err(Refusal::Cancelled)));
        let (_tx, rx) = mpsc::unbounded_channel();
        let (reply, granted) = oneshot::channel();
        let request = request(DesktopMode::View);
        tokio::join!(serve(fake.clone(), &request, reply, rx), async {
            assert_eq!(granted.await.unwrap().unwrap_err(), Refusal::Cancelled);
        });
        assert_eq!(
            fake.calls(),
            vec![Call::Start(DesktopMode::View), Call::Close]
        );
    }

    #[tokio::test]
    async fn the_stream_ending_during_the_dialog_closes_the_session() {
        let fake = Fake::new(None);
        let (tx, rx) = mpsc::unbounded_channel();
        let (reply, granted) = oneshot::channel();
        let request = request(DesktopMode::Control);
        let stream = async {
            // Input during the dialog is dropped, then the stream goes away.
            tx.send(Command::Key {
                code: 30,
                down: true,
            })
            .unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            drop(tx);
            drop(granted);
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve(fake.clone(), &request, reply, rx), stream)
        })
        .await
        .expect("the session ends when the stream is gone");
        assert_eq!(
            fake.calls(),
            vec![Call::Start(DesktopMode::Control), Call::Close]
        );
    }
}
