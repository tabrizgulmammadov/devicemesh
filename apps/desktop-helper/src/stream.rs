//! One stream connection (ADR 0027, Decision 7): the agent sends `ToHelper::Start`, the helper
//! sends `Screen` and `Frame` bodies of the chosen monitor, and the agent sends input bodies in the
//! `ToAgent` encoding and `ToHelper::Monitor` to switch the monitor. The stream ends when the agent
//! closes the connection, or with `End(HelperGone)` when the screen cannot be captured.

use crate::capture::Capturer;
use crate::framing::{Bodies, write_body};
use crate::input::{InputSink, Shown, apply};
use crate::log;
use crate::tiler::Tiler;
use devicemesh_protocol::{DesktopMode, EndReason, MAX_FPS, Monitor, ToAgent, ToHelper, ToViewer};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// The agent sends `Start` right after the stream connection; this is a generous limit.
pub const START_WAIT: Duration = Duration::from_secs(10);
/// Time between captures, so at most [`MAX_FPS`] frames a second.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(1000 / MAX_FPS as u64);
/// Bodies from the agent that wait while a large frame is written.
const QUEUE: usize = 1024;
/// Tag of `ToHelper::Monitor`; every other body on the stream is in the `ToAgent` encoding.
const T_MONITOR: u8 = 0x42;

type Incoming = std::io::Result<Option<Vec<u8>>>;

/// Run one stream until the agent closes it. `Err` says why it stopped otherwise.
pub async fn run_stream<S: AsyncRead + AsyncWrite>(
    io: S,
    capturer: &mut dyn Capturer,
    sink: &mut dyn InputSink,
) -> Result<(), String> {
    let (r, mut w) = tokio::io::split(io);
    let mut bodies = Bodies::new(r);
    let first = match tokio::time::timeout(START_WAIT, bodies.next()).await {
        Ok(Ok(Some(body))) => body,
        Ok(Ok(None)) => return Err("the agent closed the stream before Start".into()),
        Ok(Err(e)) => return Err(format!("stream: {e}")),
        Err(_) => return Err("no Start within 10 s".into()),
    };
    let (mode, monitor) = match ToHelper::decode(&first) {
        Ok(ToHelper::Start { mode, monitor, .. }) => (mode, monitor),
        _ => return Err("the first stream body is not Start".into()),
    };
    // TODO(ADR 0026 point 6): ask the person at the device (unless the device's own setting
    // allows sessions without asking) and show the indicator with Stop before the first frame.
    let monitor = match find(capturer, monitor) {
        Ok(Some(m)) => m,
        Ok(None) => {
            end(&mut w).await;
            return Err(format!("no monitor {monitor}"));
        }
        Err(e) => {
            end(&mut w).await;
            return Err(e);
        }
    };

    // Read in its own future, so input keeps coming while a large frame is written.
    let (tx, rx) = mpsc::channel::<Incoming>(QUEUE);
    let reader = async move {
        loop {
            let body = bodies.next().await;
            let last = !matches!(body, Ok(Some(_)));
            if tx.send(body).await.is_err() || last {
                break;
            }
        }
        std::future::pending::<()>().await;
    };
    let main = serve(&mut w, rx, capturer, sink, mode, monitor);
    tokio::select! {
        () = reader => Ok(()),
        result = main => result,
    }
}

async fn serve(
    w: &mut (impl AsyncWrite + Unpin),
    mut rx: mpsc::Receiver<Incoming>,
    capturer: &mut dyn Capturer,
    sink: &mut dyn InputSink,
    mode: DesktopMode,
    monitor: Monitor,
) -> Result<(), String> {
    let mut tiler = Tiler::new()?;
    let mut shown = Shown {
        frame: (u32::from(monitor.width), u32::from(monitor.height)),
        monitor,
    };
    // A `Screen` goes before the next frame: after `Start` and after every monitor switch, also
    // when the size stays the same, because the viewer starts a new picture on it.
    let mut need_screen = true;
    let mut tick = tokio::time::interval(FRAME_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            body = rx.recv() => {
                let body = match body {
                    Some(Ok(Some(body))) => body,
                    Some(Ok(None)) | None => return Ok(()),
                    Some(Err(e)) => return Err(format!("stream: {e}")),
                };
                if body.first() == Some(&T_MONITOR) {
                    let Ok(ToHelper::Monitor { id }) = ToHelper::decode(&body) else {
                        return Err("bad Monitor body from the agent".into());
                    };
                    match find(capturer, id) {
                        Ok(Some(m)) => {
                            shown.monitor = m;
                            need_screen = true;
                            tiler.reset();
                            tick.reset_immediately();
                        }
                        Ok(None) => log(&format!("no monitor {id}; the stream stays")),
                        Err(e) => {
                            end(w).await;
                            return Err(e);
                        }
                    }
                    continue;
                }
                let Ok(msg) = ToAgent::decode(&body) else {
                    return Err("bad input body from the agent".into());
                };
                if let Err(e) = apply(sink, mode, &shown, &msg) {
                    log(&format!("input: {e}"));
                }
            }
            _ = tick.tick() => {
                let frame = match capturer.capture(shown.monitor.id) {
                    Ok(frame) => frame,
                    Err(e) => {
                        end(w).await;
                        return Err(format!("capture: {e}"));
                    }
                };
                let size = (frame.width, frame.height);
                if need_screen || size != shown.frame {
                    let (Ok(width), Ok(height)) = (u16::try_from(size.0), u16::try_from(size.1))
                    else {
                        end(w).await;
                        return Err(format!("frame {}x{} is too large", size.0, size.1));
                    };
                    send(w, &ToViewer::Screen { width, height }).await?;
                    shown.frame = size;
                    need_screen = false;
                    tiler.reset();
                }
                for msg in tiler.frame(frame)? {
                    send(w, &msg).await?;
                }
            }
        }
    }
}

/// The monitor with this id, from a fresh list.
fn find(capturer: &mut dyn Capturer, id: u32) -> Result<Option<Monitor>, String> {
    let monitors = capturer.monitors().map_err(|e| format!("monitors: {e}"))?;
    Ok(monitors.into_iter().find(|m| m.id == id))
}

async fn send(w: &mut (impl AsyncWrite + Unpin), msg: &ToViewer) -> Result<(), String> {
    let body = msg.encode().map_err(|e| format!("encode: {e}"))?;
    write_body(w, &body)
        .await
        .map_err(|e| format!("stream: {e}"))
}

/// Tell the agent the helper cannot go on. The agent may be gone already.
async fn end(w: &mut (impl AsyncWrite + Unpin)) {
    let _ = send(w, &ToViewer::End(EndReason::HelperGone)).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::capture::testing::FakeScreen;
    use crate::input::testing::{Call, FakeSink};
    use crate::keys::Key;
    use devicemesh_protocol::{Button, Uuid};
    use tokio::io::DuplexStream;

    struct Agent {
        bodies: Bodies<tokio::io::ReadHalf<DuplexStream>>,
        w: tokio::io::WriteHalf<DuplexStream>,
    }

    impl Agent {
        async fn send(&mut self, body: &[u8]) {
            write_body(&mut self.w, body).await.unwrap();
        }

        async fn start(&mut self, mode: DesktopMode, monitor: u32) {
            let start = ToHelper::Start {
                session_id: Uuid::new_v4(),
                mode,
                monitor,
            };
            self.send(&start.encode()).await;
        }

        async fn next(&mut self) -> ToViewer {
            let body = tokio::time::timeout(Duration::from_secs(5), self.bodies.next())
                .await
                .expect("a body within 5 s")
                .unwrap()
                .expect("not the end");
            ToViewer::decode(&body).unwrap()
        }
    }

    /// The helper side runs `run_stream` with the fakes; returns the agent side.
    fn pair() -> (Agent, DuplexStream) {
        let (agent, helper) = tokio::io::duplex(1 << 20);
        let (r, w) = tokio::io::split(agent);
        (
            Agent {
                bodies: Bodies::new(r),
                w,
            },
            helper,
        )
    }

    fn tile_count(msg: &ToViewer) -> usize {
        match msg {
            ToViewer::Frame { tiles, .. } => tiles.len(),
            other => panic!("not a frame: {other:?}"),
        }
    }

    #[tokio::test]
    async fn start_sends_screen_then_the_whole_frame() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert_eq!(
                agent.next().await,
                ToViewer::Screen {
                    width: 100,
                    height: 70
                }
            );
            // 100x70: four tiles, two of them edge tiles.
            assert_eq!(tile_count(&agent.next().await), 4);
            drop(agent);
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut sink), test);
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_monitor_switch_sends_screen_also_for_the_same_size() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent.next().await;
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            // Monitor 2 has the same size as monitor 1.
            assert_eq!(
                agent.next().await,
                ToViewer::Screen {
                    width: 100,
                    height: 70
                }
            );
            assert_eq!(tile_count(&agent.next().await), 4);
            // An unknown monitor changes nothing; back to 1 gives Screen again.
            agent.send(&ToHelper::Monitor { id: 9 }.encode()).await;
            agent.send(&ToHelper::Monitor { id: 1 }.encode()).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert_eq!(tile_count(&agent.next().await), 4);
            drop(agent);
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut sink), test);
        assert_eq!(result, Ok(()));
        assert_eq!(screen.captured(), vec![1, 2, 1]);
    }

    #[tokio::test]
    async fn input_reaches_the_sink_in_control_mode_with_the_monitor_offset() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let test = async {
            agent.start(DesktopMode::Control, 2).await;
            agent.next().await;
            agent.next().await;
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            let click = ToAgent::Button {
                button: Button::Left,
                down: true,
            };
            agent.send(&click.encode()).await;
            agent
                .send(
                    &ToAgent::Key {
                        code: 0x28,
                        down: true,
                    }
                    .encode(),
                )
                .await;
            drop(agent);
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut helper_sink), test);
        assert_eq!(result, Ok(()));
        // Monitor 2 is at (100, 0).
        assert_eq!(
            sink.calls(),
            vec![
                Call::Move(105, 6),
                Call::Button(Button::Left, true),
                Call::Key(Key::Enter, true)
            ]
        );
    }

    #[tokio::test]
    async fn view_mode_drops_input_in_the_helper() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            agent.send(&ToAgent::Wheel { dx: 0, dy: 1 }.encode()).await;
            drop(agent);
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut helper_sink), test);
        assert_eq!(result, Ok(()));
        assert!(sink.calls().is_empty());
    }

    #[tokio::test]
    async fn a_capture_failure_ends_with_helper_gone() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        screen.fail_after(1);
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            assert_eq!(agent.next().await, ToViewer::End(EndReason::HelperGone));
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut sink), test);
        assert!(result.unwrap_err().contains("capture"));
    }

    #[tokio::test]
    async fn an_unknown_start_monitor_ends_with_helper_gone() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 7).await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::HelperGone));
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut sink), test);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_first_body_that_is_not_start_is_refused() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        agent.send(&ToHelper::Monitor { id: 1 }.encode()).await;
        let result = run_stream(io, &mut screen, &mut sink).await;
        assert!(result.unwrap_err().contains("not Start"));
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanged_screen_sends_no_more_frames_and_a_change_sends_one_tile() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let pixels = screen.pixels();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent.next().await;
            // Several frame intervals pass with nothing new.
            let quiet = tokio::time::timeout(FRAME_INTERVAL * 5, agent.bodies.next()).await;
            assert!(quiet.is_err(), "nothing changed, nothing sent");
            pixels.lock().unwrap()[0] ^= 0xFF;
            assert_eq!(tile_count(&agent.next().await), 1);
            drop(agent);
        };
        let (result, ()) = tokio::join!(run_stream(io, &mut screen, &mut sink), test);
        assert_eq!(result, Ok(()));
    }
}
