//! Wayland: the portal and PipeWire for `devicemesh-desktop-wayland` (ADR 0028, Decisions 1 to
//! 5). Built only with the feature `wayland` on Linux; the X11 helper does not link it.
//!
//! It is one more [`Backend`], so the pipe client, the consent dialog, the indicator, the tiler
//! and the stream loop are the X11 helper's.
//!
//! - A stream opens a portal session in [`Capturer::open`], after the consent dialog
//!   ([`session`], [`portal`]): ScreenCast for `view`, RemoteDesktop with ScreenCast sources for
//!   `control`. The session ends with the stream. The consent rules of the portal step (the
//!   restore token with `allow`, `persist_mode`, the portal's answer as an end reason) are
//!   [`crate::wayland_consent::portal_step`]'s; the token file is [`crate::restore_token`]'s.
//! - The lock (Decision 6): logind's `LockedHint` of the session ([`logind`]) is the stream's
//!   [`crate::desktop::Desktop`], so an `ask` stream ends on a locked session as on the Windows
//!   lock screen.
//! - Frames come from PipeWire ([`pipewire`]) into the tiler.
//! - The monitors (Decision 4): before a session one entry, [`CHOSEN_AT_THE_DEVICE`] (id 0),
//!   because the person at the device picks the screens in the desktop's dialog. During a
//!   session the granted streams ([`place`]), ids 0, 1, …; the first is primary. So a `Start`
//!   for monitor 0 shows the first granted screen, and the owner can switch between the granted
//!   ones: the control connection lists them while the session runs, and the agent passes a
//!   changed list on to the viewer. No protocol change is needed.
//! - Input (Decision 5): `NotifyPointerMotionAbsolute` with the node of the stream under the
//!   pointer ([`locate`]), buttons, discrete wheel steps and key codes, all evdev codes
//!   ([`crate::evdev`]). With `DEVICEMESH_WAYLAND_INPUT=eis` and a RemoteDesktop portal of
//!   version 2, the same input goes through EIS instead ([`eis`], Plan step 7).

pub mod eis;
pub mod logind;
pub mod pipewire;
pub mod portal;
pub mod session;

use crate::capture::{Capturer, Frame, Opening, Refused};
use crate::control::{Backend, Made};
use crate::desktop::Desktop;
use crate::evdev::{button_code, key_code};
use crate::input::{InputSink, TextFail, TextStep};
use crate::keys::Key;
use crate::log;
use crate::restore_token::{Loaded, TokenStore};
use crate::wayland_consent::{self, Portal, Request, SessionLock, StartFuture, Started};
use devicemesh_protocol::{Button, Consent, DesktopMode, EndReason, Monitor};
use logind::Logind;
use pipewire::Frames;
use portal::{Command, Granted, Scroll};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The one monitor listed before a portal session (ADR 0028, Decision 4).
pub const CHOSEN_AT_THE_DEVICE: &str = "Chosen at the device";
/// How long a new session waits for the first frame of its first screen.
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);

/// One stream the portal granted, as it describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalStream {
    /// The PipeWire node.
    pub node: u32,
    /// Position in the compositor's logical space, if the portal gives one.
    pub position: Option<(i32, i32)>,
    /// Size in the compositor's logical space, if the portal gives one.
    pub size: Option<(i32, i32)>,
    /// The portal's `mapping_id`, which names the stream's region of an EIS device.
    pub mapping_id: Option<String>,
}

/// A granted stream as a monitor of the helper's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Position and logical size at the portal's `Start`. The list keeps them for the whole
    /// session, so a desktop position (as [`crate::input::Shown::to_desktop`] gives it) is in
    /// these units.
    pub monitor: Monitor,
    pub node: u32,
    /// The stream's logical size now, which `NotifyPointerMotionAbsolute` takes ([`Self::frame`]).
    pub logical: (u32, u32),
    /// Size of the first frame in pixels: with the logical size at `Start` it gives the scale.
    first_frame: Option<(u32, u32)>,
}

impl Placed {
    fn new(monitor: Monitor, node: u32) -> Self {
        let logical = (u32::from(monitor.width), u32::from(monitor.height));
        Self {
            monitor,
            node,
            logical,
            first_frame: None,
        }
    }

    /// A frame of `size` pixels came. The portal gives the logical size only at `Start`, so the
    /// first frame sets the scale (logical size over pixels), and a frame of another size later
    /// (the screen's resolution changed) gives the new logical size at that scale. A change of
    /// the desktop's scale itself is not seen (not verified).
    pub fn frame(&mut self, size: (u32, u32)) {
        let first = *self.first_frame.get_or_insert(size);
        let scale = |pixels: u32, start: u16, first: u32| {
            let v = u64::from(pixels) * u64::from(start) / u64::from(first.max(1));
            u32::try_from(v).unwrap_or(u32::MAX).max(1)
        };
        self.logical = (
            scale(size.0, self.monitor.width, first.0),
            scale(size.1, self.monitor.height, first.1),
        );
    }
}

/// The list before a session: one entry for the screens the person at the device will pick.
/// Its size is unknown, so 0×0.
pub fn before_session() -> Vec<Monitor> {
    vec![Monitor {
        id: 0,
        name: CHOSEN_AT_THE_DEVICE.into(),
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        primary: true,
    }]
}

/// The granted streams as monitors: ids 0, 1, … in the portal's order, the first primary, named
/// "Screen 1", "Screen 2", …. A stream without a usable size is left out (the pointer could not
/// be placed on it). Positions are the portal's when it gives one for every stream; otherwise
/// the screens are laid side by side, so no two overlap and a pointer position names one screen.
pub fn place(streams: &[PortalStream]) -> Vec<Placed> {
    let sized: Vec<(&PortalStream, u16, u16)> = streams
        .iter()
        .filter_map(|s| {
            let (w, h) = s.size?;
            let w = u16::try_from(w).ok().filter(|&w| w > 0)?;
            let h = u16::try_from(h).ok().filter(|&h| h > 0)?;
            Some((s, w, h))
        })
        .collect();
    if sized.len() < streams.len() {
        log(&format!(
            "portal: {} of {} granted streams have no size and are not listed",
            streams.len() - sized.len(),
            streams.len()
        ));
    }
    let all_placed = sized.iter().all(|(s, _, _)| s.position.is_some());
    let mut next_x = 0i32;
    sized
        .into_iter()
        .enumerate()
        .map(|(i, (s, width, height))| {
            let (x, y) = match s.position {
                Some(p) if all_placed => p,
                _ => (next_x, 0),
            };
            next_x = next_x.saturating_add(i32::from(width));
            Placed::new(
                Monitor {
                    id: i as u32,
                    name: format!("Screen {}", i + 1),
                    x,
                    y,
                    width,
                    height,
                    primary: i == 0,
                },
                s.node,
            )
        })
        .collect()
}

/// A position in desktop units (as [`crate::input::Shown::to_desktop`] gives it) to a stream
/// node and a position in that stream's current logical size ([`Placed::logical`]), for
/// `NotifyPointerMotionAbsolute`. A point outside every screen goes to the nearest edge of the
/// nearest screen.
pub fn locate(placed: &[Placed], x: i32, y: i32) -> Option<(u32, f64, f64)> {
    placed
        .iter()
        .map(|p| {
            let m = &p.monitor;
            let (x0, y0) = (i64::from(m.x), i64::from(m.y));
            let (x1, y1) = (x0 + i64::from(m.width) - 1, y0 + i64::from(m.height) - 1);
            let (cx, cy) = (i64::from(x).clamp(x0, x1), i64::from(y).clamp(y0, y1));
            let far = (cx - i64::from(x)).pow(2) + (cy - i64::from(y)).pow(2);
            // From the size at Start to the size now; the same when the size did not change.
            let scaled =
                |v: i64, now: u32, start: u16| v as f64 * f64::from(now) / f64::from(start);
            let lx = scaled(cx - x0, p.logical.0, m.width);
            let ly = scaled(cy - y0, p.logical.1, m.height);
            (far, p.node, lx, ly)
        })
        .min_by_key(|&(far, ..)| far)
        .map(|(_, node, lx, ly)| (node, lx, ly))
}

/// The size of the black frame shown before a screen's first frame: its logical size, scaled
/// down to fit [`pipewire::MAX_SIDE`] with its shape kept, because the portal's size claim is
/// not checked and no stream sends a larger frame. The viewer's positions on it still reach the
/// screen ([`crate::input::Shown::to_desktop`] scales from the frame to the monitor).
pub fn placeholder_size(width: u16, height: u16) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let max = u64::from(pipewire::MAX_SIDE);
    let (w, h) = if w.max(h) <= max {
        (w, h)
    } else if w >= h {
        (max, (h * max / w).max(1))
    } else {
        ((w * max / h).max(1), max)
    };
    (w as u32, h as u32)
}

/// The black frame before a screen's first frame ([`placeholder_size`]).
pub fn placeholder(width: u16, height: u16) -> Result<Frame, String> {
    let (w, h) = placeholder_size(width, height);
    Frame::new(w, h, [0, 0, 0, 0xFF].repeat(w as usize * h as usize))
}

/// The portal sessions of the Wayland program, each on a thread of its own ([`session`]).
struct PortalThreads;

impl Portal for PortalThreads {
    type Session = (Granted, session::Commands);

    /// Dropping the future drops the command sender, which closes the portal session.
    fn start(&self, request: Request) -> StartFuture<Self::Session> {
        Box::pin(async move {
            let (granted, commands) = session::open(request).await?;
            Ok(Started {
                restore_token: granted.restore_token.clone(),
                session: (granted, commands),
            })
        })
    }
}

/// The token store when there is no folder for it (neither `XDG_STATE_HOME` nor `HOME`): no
/// token is kept, so an `allow` session asks in the portal dialog every time.
pub struct NoTokenFolder;

impl TokenStore for NoTokenFolder {
    fn load(&self) -> Loaded {
        Loaded::Missing
    }

    fn store(&self, _token: &str) -> Result<(), String> {
        Err("no folder for the portal token (neither XDG_STATE_HOME nor HOME is set)".into())
    }

    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The restore tokens of `allow`, one per mode. The portal keeps ScreenCast grants (`view`) and
/// RemoteDesktop grants (`control`) apart (xdg-desktop-portal 1.18.4, its tables `screencast`
/// and `remote-desktop`), so a token restores only a session of its own mode, and a token passed
/// to the other mode is spent for nothing.
pub struct Tokens {
    pub view: Arc<dyn TokenStore>,
    pub control: Arc<dyn TokenStore>,
}

impl Tokens {
    /// No token is kept for either mode ([`NoTokenFolder`]).
    pub fn none() -> Self {
        Self {
            view: Arc::new(NoTokenFolder),
            control: Arc::new(NoTokenFolder),
        }
    }

    /// The store of a stream's mode. With `ask` the other mode's token is deleted too, so that
    /// `ask` leaves no token behind after its first stream, whatever the mode.
    fn for_stream(&self, consent: Consent, mode: DesktopMode) -> Arc<dyn TokenStore> {
        let (own, other) = if mode.allows_input() {
            (&self.control, &self.view)
        } else {
            (&self.view, &self.control)
        };
        if consent.is_ask()
            && let Err(e) = other.delete()
        {
            log(&format!("portal token: {e}"));
        }
        own.clone()
    }
}

/// The monitor list of the running session, which the control connection shows too.
type Published = Arc<Mutex<Option<(u64, Vec<Monitor>)>>>;

/// The Wayland backend: portal sessions, PipeWire frames, portal input.
pub struct Wayland {
    tokens: Arc<Tokens>,
    session: Option<String>,
    published: Published,
    next: AtomicU64,
}

impl Wayland {
    /// `tokens` keeps the portal's restore tokens for `allow` ([`crate::restore_token`]).
    /// `session` is the logind session whose `LockedHint` is read (`XDG_SESSION_ID`); `None`
    /// reads logind's `auto` session of the program.
    pub fn new(tokens: Tokens, session: Option<String>) -> Self {
        Self {
            tokens: Arc::new(tokens),
            session,
            published: Published::default(),
            next: AtomicU64::new(1),
        }
    }

    fn screen(&self, link: Link) -> WaylandScreen {
        WaylandScreen {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            tokens: self.tokens.clone(),
            published: self.published.clone(),
            link,
            frames: None,
            last: Vec::new(),
        }
    }
}

impl Backend for Wayland {
    /// The control connection's list: the running session's screens, or the one entry before.
    fn capturer(&self) -> Result<Box<dyn Capturer>, String> {
        Ok(Box::new(self.screen(Link::default())))
    }

    fn input(&self) -> Result<Box<dyn InputSink>, String> {
        Err("on Wayland, input comes with the screen's portal session".into())
    }

    /// H.264 with Cisco's OpenH264, when it is installed (ADR 0036).
    fn video(&self) -> Option<Box<dyn crate::video::VideoMaker>> {
        crate::video::native()
    }

    fn encodes_video(&self) -> bool {
        crate::video::linux::available()
    }

    /// logind's `LockedHint` of the session, read on a thread of its own.
    fn desktop(&self) -> Result<Box<dyn Desktop>, String> {
        Ok(Box::new(SessionLock::new(Logind::start(
            self.session.clone(),
        ))))
    }

    fn screen_and_input(&self) -> (Made<dyn Capturer>, Made<dyn InputSink>) {
        let link = Link::default();
        let input = WaylandInput {
            link: link.clone(),
            warned: false,
        };
        (Ok(Box::new(self.screen(link))), Ok(Box::new(input)))
    }
}

/// What the screen and the input of one stream share once the portal granted the session.
struct Live {
    commands: session::Commands,
    placed: Vec<Placed>,
}

/// Shared on the stream's thread only.
type Link = Rc<RefCell<Option<Live>>>;

/// The screen of one stream, or the control connection's monitor list.
struct WaylandScreen {
    id: u64,
    tokens: Arc<Tokens>,
    published: Published,
    link: Link,
    frames: Option<Frames>,
    /// The last frame of each screen, sent again while the screen does not change (PipeWire
    /// sends a frame only when something changed).
    last: Vec<Option<Frame>>,
}

impl WaylandScreen {
    async fn start(&mut self, mode: DesktopMode, consent: Consent) -> Result<(), Refused> {
        if self.link.borrow().is_some() {
            return Ok(());
        }
        let tokens = self.tokens.for_stream(consent, mode);
        let started = wayland_consent::portal_step(consent, mode, tokens.as_ref(), &PortalThreads)
            .await
            .map_err(|r| Refused {
                reason: r.reason,
                why: r.why,
            })?;
        let (granted, commands) = started.session;
        let placed = place(&granted.streams);
        if placed.is_empty() {
            return Err(Refused {
                reason: EndReason::HelperGone,
                why: "the portal granted no screen with a size".into(),
            });
        }
        let nodes = placed.iter().map(|p| p.node).collect();
        let frames = Frames::start(granted.remote, nodes)
            .await
            .map_err(|why| Refused {
                reason: EndReason::HelperGone,
                why,
            })?;
        frames.first(0, FIRST_FRAME_WAIT).await;
        let monitors: Vec<Monitor> = placed.iter().map(|p| p.monitor.clone()).collect();
        log(&format!("portal: {} screen(s) granted", monitors.len()));
        if let Ok(mut p) = self.published.lock() {
            *p = Some((self.id, monitors));
        }
        self.last = vec![None; placed.len()];
        self.frames = Some(frames);
        *self.link.borrow_mut() = Some(Live { commands, placed });
        Ok(())
    }
}

impl Capturer for WaylandScreen {
    fn open(&mut self, mode: DesktopMode, consent: Consent) -> Opening<'_> {
        Box::pin(self.start(mode, consent))
    }

    fn monitors(&mut self) -> Result<Vec<Monitor>, String> {
        if let Some(live) = self.link.borrow().as_ref() {
            return Ok(live.placed.iter().map(|p| p.monitor.clone()).collect());
        }
        let published = self
            .published
            .lock()
            .map_err(|_| "the monitor list is poisoned")?
            .as_ref()
            .map(|(_, list)| list.clone());
        Ok(published.unwrap_or_else(before_session))
    }

    fn capture(&mut self, id: u32) -> Result<Frame, String> {
        let mut link = self.link.borrow_mut();
        let live = link.as_mut().ok_or("no portal session")?;
        // Input that waited for room in the queue to the portal thread goes on.
        let _ = live.commands.flush();
        // The desktop ended the session (the person at the device stopped sharing): PipeWire
        // may only pause the stream then, so the last frame would show on forever.
        if live.commands.is_closed() {
            return Err("the portal session ended".into());
        }
        let index = live
            .placed
            .iter()
            .position(|p| p.monitor.id == id)
            .ok_or(format!("no screen {id}"))?;
        let frames = self.frames.as_ref().ok_or("no PipeWire stream")?;
        let last = self.last.get_mut(index).ok_or(format!("no screen {id}"))?;
        if let Some(frame) = frames.take(index)? {
            live.placed[index].frame((frame.width, frame.height));
            *last = Some(frame);
        }
        match last {
            Some(frame) => Ok(frame.clone()),
            // Nothing came yet: black until the first frame.
            None => {
                let m = &live.placed[index].monitor;
                placeholder(m.width, m.height)
            }
        }
    }
}

impl Drop for WaylandScreen {
    fn drop(&mut self) {
        if let Ok(mut p) = self.published.lock()
            && p.as_ref().is_some_and(|(owner, _)| *owner == self.id)
        {
            *p = None;
        }
    }
}

/// The input of one stream: events to the portal session's thread, never waiting
/// ([`session::Commands`]).
struct WaylandInput {
    link: Link,
    /// A key without an evdev code was logged.
    warned: bool,
}

impl WaylandInput {
    fn send(&self, command: impl FnOnce(&Live) -> Option<Command>) -> Result<(), String> {
        let mut link = self.link.borrow_mut();
        let live = link.as_mut().ok_or("no portal session")?;
        match command(live) {
            Some(c) => live
                .commands
                .send(c)
                .map_err(|_| "the portal session ended".into()),
            None => Ok(()),
        }
    }
}

impl InputSink for WaylandInput {
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.send(|live| {
            locate(&live.placed, x, y).map(|(node, x, y)| Command::Pointer { node, x, y })
        })
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        let code = button_code(button);
        self.send(|_| Some(Command::Button { code, down }))
    }

    /// The protocol's positive `dy` scrolls up and positive `dx` left; the portal's discrete
    /// steps follow Wayland, where positive scrolls down and right (not verified on GNOME and
    /// KDE).
    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        if dy != 0 {
            self.send(|_| {
                Some(Command::Wheel {
                    axis: Scroll::Vertical,
                    steps: dy.saturating_neg(),
                })
            })?;
        }
        if dx != 0 {
            self.send(|_| {
                Some(Command::Wheel {
                    axis: Scroll::Horizontal,
                    steps: dx.saturating_neg(),
                })
            })?;
        }
        Ok(())
    }

    fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
        match key_code(key) {
            Some(code) => self.send(|_| Some(Command::Key { code, down })),
            None => {
                if !self.warned {
                    self.warned = true;
                    log(&format!("Wayland: no evdev code for {key:?}; dropped"));
                }
                Ok(())
            }
        }
    }

    /// Through the portal's keysyms; EIS has key codes only.
    fn type_text(&mut self, steps: &[TextStep]) -> Result<(), TextFail> {
        let setting = std::env::var(eis::INPUT_ENV).ok();
        if eis::choose(setting.as_deref(), eis::EIS_VERSION).0 == eis::InputPath::Eis {
            return Err(TextFail::Unsupported);
        }
        let steps = steps.to_vec();
        self.send(|_| Some(Command::Text(steps)))
            .map_err(TextFail::Failed)
    }

    // The clipboard: the portal has no way to read it, so the default answers "not supported".
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::input::Shown;

    fn stream(node: u32, position: Option<(i32, i32)>, size: Option<(i32, i32)>) -> PortalStream {
        PortalStream {
            node,
            position,
            size,
            mapping_id: None,
        }
    }

    fn rects(placed: &[Placed]) -> Vec<(u32, u32, i32, i32, u16, u16, bool)> {
        placed
            .iter()
            .map(|p| {
                let m = &p.monitor;
                (m.id, p.node, m.x, m.y, m.width, m.height, m.primary)
            })
            .collect()
    }

    #[test]
    fn before_a_session_one_entry_stands_for_the_screens_chosen_at_the_device() {
        let list = before_session();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].id, list[0].name.as_str()),
            (0, CHOSEN_AT_THE_DEVICE)
        );
        assert!(list[0].primary);
        assert!(
            devicemesh_protocol::FromHelper::Monitors(list)
                .encode()
                .is_ok()
        );
    }

    #[test]
    fn granted_streams_become_monitors_with_the_portals_positions() {
        let placed = place(&[
            stream(51, Some((1920, 0)), Some((1280, 1024))),
            stream(50, Some((0, 0)), Some((1920, 1080))),
        ]);
        assert_eq!(
            rects(&placed),
            vec![
                (0, 51, 1920, 0, 1280, 1024, true),
                (1, 50, 0, 0, 1920, 1080, false)
            ]
        );
        assert_eq!(placed[0].monitor.name, "Screen 1");
        assert_eq!(placed[1].monitor.name, "Screen 2");
    }

    #[test]
    fn without_every_position_the_screens_are_laid_side_by_side() {
        let placed = place(&[
            stream(7, Some((500, 500)), Some((800, 600))),
            stream(8, None, Some((1024, 768))),
        ]);
        assert_eq!(
            rects(&placed),
            vec![
                (0, 7, 0, 0, 800, 600, true),
                (1, 8, 800, 0, 1024, 768, false)
            ]
        );
    }

    #[test]
    fn streams_without_a_usable_size_are_left_out() {
        let placed = place(&[
            stream(1, Some((0, 0)), None),
            stream(2, Some((0, 0)), Some((0, 600))),
            stream(3, Some((0, 0)), Some((70_000, 600))),
            stream(4, Some((10, 20)), Some((640, 480))),
        ]);
        assert_eq!(rects(&placed), vec![(0, 4, 10, 20, 640, 480, true)]);
        assert!(place(&[]).is_empty());
    }

    #[test]
    fn a_desktop_position_names_the_stream_and_its_logical_position() {
        let placed = place(&[
            stream(50, Some((0, 0)), Some((1920, 1080))),
            stream(51, Some((1920, 0)), Some((1280, 1024))),
        ]);
        assert_eq!(locate(&placed, 100, 200), Some((50, 100.0, 200.0)));
        assert_eq!(locate(&placed, 1920 + 5, 7), Some((51, 5.0, 7.0)));
        // Outside every screen: the nearest edge of the nearest screen.
        assert_eq!(locate(&placed, 4000, 2000), Some((51, 1279.0, 1023.0)));
        assert_eq!(locate(&placed, -10, 1079), Some((50, 0.0, 1079.0)));
        assert_eq!(locate(&[], 1, 1), None);
    }

    #[test]
    fn a_viewer_position_on_a_scaled_frame_reaches_the_streams_logical_position() {
        // The second screen, 1280x1024 logical, sent as 2560x2048 pixels (scale 2).
        let placed = place(&[
            stream(50, Some((0, 0)), Some((1920, 1080))),
            stream(51, Some((1920, 0)), Some((1280, 1024))),
        ]);
        let shown = Shown {
            monitor: placed[1].monitor.clone(),
            frame: (2560, 2048),
        };
        let (x, y) = shown.to_desktop(1000, 2000);
        assert_eq!(locate(&placed, x, y), Some((51, 500.0, 1000.0)));
    }

    fn near(got: Option<(u32, f64, f64)>, want: (u32, f64, f64)) {
        let (node, x, y) = got.expect("a screen");
        assert!(
            node == want.0 && (x - want.1).abs() <= 1.0 && (y - want.2).abs() <= 1.0,
            "{got:?} is not near {want:?}"
        );
    }

    #[test]
    fn after_a_resolution_change_the_pointer_follows_the_screens_new_size() {
        // 1920x1080 at Start at scale 1, then the screen changes to 1280x720; the second screen
        // is 1280x1024 logical, sent as 2560x2048 pixels, then changes to 1920x1200 pixels.
        let mut placed = place(&[
            stream(50, Some((0, 0)), Some((1920, 1080))),
            stream(51, Some((1920, 0)), Some((1280, 1024))),
        ]);
        placed[0].frame((1920, 1080));
        placed[0].frame((1280, 720));
        let shown = Shown {
            monitor: placed[0].monitor.clone(),
            frame: (1280, 720),
        };
        let (x, y) = shown.to_desktop(640, 360);
        assert_eq!(locate(&placed, x, y), Some((50, 640.0, 360.0)));
        let (x, y) = shown.to_desktop(1279, 719);
        near(locate(&placed, x, y), (50, 1279.0, 719.0));
        // The second screen keeps its scale of 2.
        placed[1].frame((2560, 2048));
        assert_eq!(locate(&placed, 1920 + 640, 512), Some((51, 640.0, 512.0)));
        placed[1].frame((1920, 1200));
        let shown = Shown {
            monitor: placed[1].monitor.clone(),
            frame: (1920, 1200),
        };
        let (x, y) = shown.to_desktop(960, 600);
        assert_eq!(locate(&placed, x, y), Some((51, 480.0, 300.0)));
        // The monitor list keeps the sizes of Start.
        assert_eq!(
            (placed[0].monitor.width, placed[1].monitor.width),
            (1920, 1280)
        );
    }

    #[test]
    fn the_black_frame_before_the_first_one_is_never_larger_than_a_stream_can_send() {
        assert_eq!(placeholder_size(1920, 1080), (1920, 1080));
        assert_eq!(placeholder_size(8192, 8192), (8192, 8192));
        // A size no PipeWire stream here sends is scaled down, keeping its shape.
        assert_eq!(placeholder_size(u16::MAX, u16::MAX), (8192, 8192));
        assert_eq!(placeholder_size(16384, 4096), (8192, 2048));
        assert_eq!(placeholder_size(4096, 32768), (1024, 8192));
        assert_eq!(placeholder_size(u16::MAX, 1), (8192, 1));
        let f = placeholder(640, 480).unwrap();
        assert_eq!((f.width, f.height, f.bgra.len()), (640, 480, 640 * 480 * 4));
        assert_eq!(&f.bgra[..4], &[0, 0, 0, 0xFF]);
        // The viewer's position on it still reaches the screen's logical position.
        let placed = place(&[stream(50, Some((0, 0)), Some((16384, 4096)))]);
        let shown = Shown {
            monitor: placed[0].monitor.clone(),
            frame: placeholder_size(16384, 4096),
        };
        let (x, y) = shown.to_desktop(4096, 1024);
        assert_eq!(locate(&placed, x, y), Some((50, 8192.0, 2048.0)));
    }

    #[test]
    fn without_a_token_folder_nothing_is_kept() {
        let store = NoTokenFolder;
        assert!(matches!(store.load(), Loaded::Missing));
        assert!(store.store("token").is_err());
        assert!(store.delete().is_ok());
    }

    #[tokio::test]
    async fn the_view_token_and_the_control_token_never_replace_each_other() {
        use crate::wayland_consent::portal_step;
        use crate::wayland_consent::testing::{Behaviour, FakePortal, MemoryTokens, Prompt};
        // An `allow` device whose control grant is stored. The portal keeps ScreenCast and
        // RemoteDesktop grants apart, so the control token restores only a control session.
        let control = Arc::new(MemoryTokens::holding("control-1"));
        let view = Arc::new(MemoryTokens::default());
        let tokens = Tokens {
            view: view.clone(),
            control: control.clone(),
        };
        let portal = FakePortal::new(Behaviour::Desktop {
            valid_token: Some("control-1".into()),
            next_token: Some("control-2".into()),
            prompt: Prompt::Approve(Some("view-1".into())),
        });
        // A view session: the control token is not spent on it.
        let store = tokens.for_stream(Consent::Allow, DesktopMode::View);
        portal_step(Consent::Allow, DesktopMode::View, store.as_ref(), &portal)
            .await
            .unwrap();
        assert_eq!(portal.requests()[0].restore_token, None);
        assert_eq!(view.token().as_deref(), Some("view-1"));
        assert_eq!(control.token().as_deref(), Some("control-1"));
        // The next control session still starts without the dialog.
        let store = tokens.for_stream(Consent::Allow, DesktopMode::Control);
        portal_step(
            Consent::Allow,
            DesktopMode::Control,
            store.as_ref(),
            &portal,
        )
        .await
        .unwrap();
        assert_eq!(
            portal.requests()[1].restore_token.as_deref(),
            Some("control-1")
        );
        assert_eq!(portal.prompts(), 1);
        assert_eq!(control.token().as_deref(), Some("control-2"));
        // `ask` deletes both at the next stream of either mode.
        let store = tokens.for_stream(Consent::Ask, DesktopMode::View);
        portal_step(Consent::Ask, DesktopMode::View, store.as_ref(), &portal)
            .await
            .unwrap();
        assert_eq!((view.token(), control.token()), (None, None));
    }

    fn live_input(placed: Vec<Placed>) -> (WaylandInput, tokio::sync::mpsc::Receiver<Command>) {
        let (commands, rx) = session::Commands::channel(session::QUEUE);
        let link = Link::default();
        *link.borrow_mut() = Some(Live { commands, placed });
        (
            WaylandInput {
                link,
                warned: false,
            },
            rx,
        )
    }

    #[test]
    fn capture_fails_once_the_desktop_ended_the_portal_session() {
        let placed = place(&[stream(50, Some((0, 0)), Some((8, 6)))]);
        let (input, rx) = live_input(placed);
        let backend = Wayland::new(Tokens::none(), None);
        let mut screen = backend.screen(input.link.clone());
        // The session thread is gone (the desktop closed the session), the stream still runs.
        drop(rx);
        let e = screen.capture(0).unwrap_err();
        assert!(e.contains("portal session ended"), "{e}");
    }

    #[test]
    fn input_becomes_portal_commands_with_the_wayland_wheel_signs() {
        let placed = place(&[stream(50, Some((0, 0)), Some((800, 600)))]);
        let (mut input, mut rx) = live_input(placed);
        input.mouse_move(10, 20).unwrap();
        input.button(Button::Right, true).unwrap();
        // Up and left in the protocol: negative steps for the portal.
        input.wheel(1, 2).unwrap();
        input.key(Key::Enter, true).unwrap();
        input.key(Key::Char('a'), false).unwrap();
        let mut got = Vec::new();
        while let Ok(c) = rx.try_recv() {
            got.push(c);
        }
        assert_eq!(
            got,
            vec![
                Command::Pointer {
                    node: 50,
                    x: 10.0,
                    y: 20.0
                },
                Command::Button {
                    code: 0x111,
                    down: true
                },
                Command::Wheel {
                    axis: Scroll::Vertical,
                    steps: -2
                },
                Command::Wheel {
                    axis: Scroll::Horizontal,
                    steps: -1
                },
                // KEY_ENTER and KEY_A.
                Command::Key {
                    code: 28,
                    down: true
                },
                Command::Key {
                    code: 30,
                    down: false
                },
            ]
        );
    }

    #[test]
    fn input_before_the_session_or_after_it_ended_is_an_error() {
        let mut input = WaylandInput {
            link: Link::default(),
            warned: false,
        };
        assert!(input.mouse_move(1, 1).is_err());
        let (mut input, rx) = live_input(place(&[stream(1, None, Some((10, 10)))]));
        drop(rx);
        assert!(input.button(Button::Left, true).is_err());
    }

    #[test]
    fn the_control_list_shows_the_running_session_and_falls_back_after_it() {
        let backend = Wayland::new(Tokens::none(), None);
        let mut lister = backend.capturer().unwrap();
        assert_eq!(lister.monitors().unwrap(), before_session());
        let mut screen = backend.screen(Link::default());
        let granted = place(&[stream(9, None, Some((640, 480)))]);
        let list: Vec<Monitor> = granted.iter().map(|p| p.monitor.clone()).collect();
        *backend.published.lock().unwrap() = Some((screen.id, list.clone()));
        assert_eq!(lister.monitors().unwrap(), list);
        assert_eq!(screen.monitors().unwrap(), list);
        drop(screen);
        assert_eq!(lister.monitors().unwrap(), before_session());
    }
}
