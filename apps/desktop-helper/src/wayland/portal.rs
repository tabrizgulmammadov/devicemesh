//! The xdg-desktop-portal side of a stream (ADR 0028, Decision 2), behind [`Portal`] so that the
//! session logic ([`super::session`]) is tested with a fake ([`PortalCalls`]).
//!
//! - `view`: a ScreenCast session only: `MONITOR`, several screens, the cursor drawn into the
//!   frames (`EMBEDDED`) when the portal offers it. No input device is asked for, so the dialog
//!   offers no control.
//! - `control`: a RemoteDesktop session with keyboard and pointer, and ScreenCast sources on the
//!   same session, so absolute pointer motion can name a stream.
//!
//! Each portal session has its own D-Bus connection, and the app ID
//! [`APP_ID`] is registered on it first (`org.freedesktop.host.portal.Registry`), because the
//! portal ties the registration to the connection. Without the Registry (xdg-desktop-portal
//! 1.18.4 on Ubuntu 24.04 has none) the session goes on, and the portal names the program by its
//! systemd unit, if any (ADR 0028, Spike results).
//!
//! `persist_mode` and the restore token come in the [`Request`] that the consent rules
//! ([`crate::wayland_consent::portal_step`]) make from the consent setting and the token file.
//!
//! Input goes through `Notify*`, or through EIS when [`super::eis::choose`] says so; the choice
//! is made once per session, right after `Start` (ADR 0028, Plan step 7).

use super::PortalStream;
use super::eis::{self, Eis, InputPath, Screen};
use crate::log;
use crate::wayland_consent::{PersistMode, PortalError, Request};
use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{Session, SessionPortal};
use ashpd::zbus::export::futures_core::Stream;
use ashpd::{AppID, register_host_app_with_connection};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};

/// The app ID the dialog and the desktop's permission store name (ADR 0028, Decision 2).
pub const APP_ID: &str = "io.github.tabrizgulmammadov.devicemesh.desktop";

/// What the portal granted.
#[derive(Debug)]
pub struct Granted {
    pub streams: Vec<PortalStream>,
    /// The PipeWire remote that shows only the granted streams.
    pub remote: OwnedFd,
    pub restore_token: Option<String>,
}

/// Scroll direction of a wheel step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Vertical,
    Horizontal,
}

/// One input event for the portal, in its own terms.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// `NotifyPointerMotionAbsolute`: a position in the stream's logical size.
    Pointer { node: u32, x: f64, y: f64 },
    /// `NotifyPointerButton` with an evdev button code.
    Button { code: u32, down: bool },
    /// `NotifyPointerAxisDiscrete`: positive steps scroll down or right.
    Wheel { axis: Scroll, steps: i32 },
    /// `NotifyKeyboardKeycode` with an evdev key code.
    Key { code: u32, down: bool },
    /// A text to type: characters with `NotifyKeyboardKeysym` (Unicode keysyms, so the
    /// compositor finds the key whatever the layout), Enter and Tab with their key codes.
    Text(Vec<crate::input::TextStep>),
}

/// The portal calls of one stream. One value serves one portal session.
pub(crate) trait PortalCalls {
    /// Create the session, select what to share, `Start` (the desktop shows its dialog here) and
    /// open the PipeWire remote.
    async fn start(&mut self, request: &Request) -> Result<Granted, PortalError>;
    /// Send one input event in the session.
    async fn input(&self, command: Command) -> Result<(), String>;
    /// End the session, if one was made.
    async fn close(&mut self);
    /// Returns when the desktop ended the started session (the portal's `Closed`: the person at
    /// the device stopped sharing, or the portal went away, or the EIS server of the session
    /// ended its connection); never when that cannot be known.
    async fn closed(&self);
}

/// What the portal gets for a text, key by key: a keysym, or (`true`) an evdev key code for
/// Enter and Tab.
pub fn text_keys(steps: &[crate::input::TextStep]) -> Vec<(i32, bool)> {
    use crate::input::TextStep;
    use crate::keys::Key;
    let code = |key| crate::evdev::key_code(key).and_then(|c| i32::try_from(c).ok());
    let mut keys = Vec::new();
    for step in steps {
        match step {
            TextStep::Chars(chars) => keys.extend(
                chars
                    .chars()
                    .filter_map(|c| i32::try_from(crate::x11::char_keysym(c)).ok())
                    .map(|sym| (sym, false)),
            ),
            TextStep::Enter => keys.extend(code(Key::Enter).map(|c| (c, true))),
            TextStep::Tab => keys.extend(code(Key::Tab).map(|c| (c, true))),
        }
    }
    keys
}

/// The session of a running stream.
enum Held {
    Cast(Session<Screencast>),
    Remote(RemoteDesktop, Session<RemoteDesktop>, Input),
}

/// Where the input of a RemoteDesktop session goes.
enum Input {
    Notify,
    Eis(Box<Eis>),
}

/// The portal through `ashpd` on the session bus.
#[derive(Default)]
pub struct Ashpd {
    /// The session from `CreateSession` on, also while the desktop's dialog shows, so that
    /// [`PortalCalls::close`] calls `Session.Close` when the start failed or was abandoned (the
    /// stream ended during the dialog, or nobody answered within 30 s and the start was
    /// dropped). `Close` "ends all related user interaction (dialogs, etc)" (the portal's
    /// `org.freedesktop.portal.Session`), so the dialog does not stay after the stream ended
    /// (not verified on a desktop).
    held: Option<Held>,
}

/// Logged once: the Registry is missing on every session of an older portal.
static NO_REGISTRY_LOGGED: AtomicBool = AtomicBool::new(false);

fn refusal(what: &str, e: ashpd::Error) -> PortalError {
    use ashpd::desktop::ResponseError;
    match e {
        ashpd::Error::Response(ResponseError::Cancelled) => PortalError::Cancelled,
        ashpd::Error::PortalNotFound(_) => PortalError::Unavailable(format!("{what}: {e}")),
        ashpd::Error::Zbus(ref z) if missing(z) => PortalError::Unavailable(format!("{what}: {e}")),
        e => PortalError::Failed(format!("{what}: {e}")),
    }
}

/// No portal service on the bus, or no such portal interface. xdg-desktop-portal 1.18.4 answers
/// a missing interface (RemoteDesktop on wlroots) with `InvalidArgs` "No such interface" while
/// the proxy is built (seen in the headless sway run, ADR 0028 Spike results).
fn missing(e: &ashpd::zbus::Error) -> bool {
    use ashpd::zbus::fdo::Error as Fdo;
    match e {
        ashpd::zbus::Error::FDO(f) => match &**f {
            Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) => true,
            Fdo::InvalidArgs(m) => m.contains("No such interface"),
            _ => false,
        },
        _ => false,
    }
}

/// `what` failed with `e`, as a [`PortalError`].
fn at(what: &'static str) -> impl Fn(ashpd::Error) -> PortalError {
    move |e| refusal(what, e)
}

fn persist_mode(mode: PersistMode) -> ashpd::desktop::PersistMode {
    match mode {
        PersistMode::DoNot => ashpd::desktop::PersistMode::DoNot,
        PersistMode::UntilRevoked => ashpd::desktop::PersistMode::ExplicitlyRevoked,
    }
}

fn streams(granted: &[ashpd::desktop::screencast::Stream]) -> Vec<PortalStream> {
    granted
        .iter()
        .map(|s| PortalStream {
            node: s.pipe_wire_node_id(),
            position: s.position(),
            size: s.size(),
            mapping_id: s.mapping_id().map(str::to_owned),
        })
        .collect()
}

impl Ashpd {
    /// A new D-Bus connection with the app ID registered on it, the ScreenCast portal on it and
    /// the sources to select.
    async fn connect()
    -> Result<(ashpd::zbus::Connection, Screencast, SelectSourcesOptions), PortalError> {
        let conn = ashpd::zbus::Connection::session()
            .await
            .map_err(|e| refusal("D-Bus session bus", e.into()))?;
        match AppID::try_from(APP_ID) {
            Ok(id) => {
                if let Err(e) = register_host_app_with_connection(conn.clone(), id).await
                    && !NO_REGISTRY_LOGGED.swap(true, Ordering::Relaxed)
                {
                    log(&format!(
                        "portal: app ID {APP_ID} not registered ({e}); the portal names this \
                         program by its systemd unit, if any"
                    ));
                }
            }
            Err(e) => log(&format!("portal: app ID {APP_ID}: {e}")),
        }
        let sc = Screencast::with_connection(conn.clone())
            .await
            .map_err(at("ScreenCast"))?;
        let mut sources = SelectSourcesOptions::default()
            .set_sources(SourceType::MONITOR)
            .set_multiple(true);
        let cursors = sc.available_cursor_modes().await.unwrap_or_default();
        if cursors.contains(CursorMode::EMBEDDED) {
            sources = sources.set_cursor_mode(CursorMode::EMBEDDED);
        }
        Ok((conn, sc, sources))
    }

    /// `view`: ScreenCast only.
    async fn cast(&mut self, request: &Request) -> Result<Granted, PortalError> {
        let (_, sc, sources) = Self::connect().await?;
        let session = sc
            .create_session(Default::default())
            .await
            .map_err(at("ScreenCast.CreateSession"))?;
        // Held from here, so that `close` ends it, with its dialog, in every case (see `held`).
        let Held::Cast(session) = self.held.insert(Held::Cast(session)) else {
            return Err(PortalError::Failed("ScreenCast session not held".into()));
        };
        let sources = sources
            .set_persist_mode(persist_mode(request.persist))
            .set_restore_token(request.restore_token.as_deref());
        sc.select_sources(session, sources)
            .await
            .map_err(at("ScreenCast.SelectSources"))?
            .response()
            .map_err(at("ScreenCast.SelectSources"))?;
        let response = sc
            .start(session, None, Default::default())
            .await
            .map_err(at("ScreenCast.Start"))?
            .response()
            .map_err(at("ScreenCast.Start"))?;
        let remote = sc
            .open_pipe_wire_remote(session, Default::default())
            .await
            .map_err(at("ScreenCast.OpenPipeWireRemote"))?;
        Ok(Granted {
            streams: streams(response.streams()),
            remote,
            restore_token: response.restore_token().map(str::to_owned),
        })
    }

    /// `control`: RemoteDesktop with keyboard and pointer, and the screens on the same session.
    async fn remote(&mut self, request: &Request) -> Result<Granted, PortalError> {
        let (conn, sc, sources) = Self::connect().await?;
        let rd = RemoteDesktop::with_connection(conn)
            .await
            .map_err(at("RemoteDesktop"))?;
        let session = rd
            .create_session(Default::default())
            .await
            .map_err(at("RemoteDesktop.CreateSession"))?;
        // Held from here, as in `cast`.
        let Held::Remote(rd, session, input) =
            self.held.insert(Held::Remote(rd, session, Input::Notify))
        else {
            return Err(PortalError::Failed("RemoteDesktop session not held".into()));
        };
        // For a RemoteDesktop session the backend takes persist_mode and the token from
        // SelectDevices (ADR 0028, Context).
        let devices = SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
            .set_persist_mode(persist_mode(request.persist))
            .set_restore_token(request.restore_token.as_deref());
        rd.select_devices(session, devices)
            .await
            .map_err(at("RemoteDesktop.SelectDevices"))?
            .response()
            .map_err(at("RemoteDesktop.SelectDevices"))?;
        sc.select_sources(session, sources)
            .await
            .map_err(at("ScreenCast.SelectSources"))?
            .response()
            .map_err(at("ScreenCast.SelectSources"))?;
        let response = rd
            .start(session, None, Default::default())
            .await
            .map_err(at("RemoteDesktop.Start"))?
            .response()
            .map_err(at("RemoteDesktop.Start"))?;
        let devices = response.devices();
        if !devices.contains(DeviceType::POINTER | DeviceType::KEYBOARD) {
            log(&format!(
                "portal: the desktop granted only {devices:?}; the rest of the input is dropped"
            ));
        }
        let remote = sc
            .open_pipe_wire_remote(session, Default::default())
            .await
            .map_err(at("ScreenCast.OpenPipeWireRemote"))?;
        let streams = streams(response.streams());
        *input = input_path(rd, session, &streams).await?;
        Ok(Granted {
            streams,
            remote,
            restore_token: response.restore_token().map(str::to_owned),
        })
    }
}

/// The input of a started RemoteDesktop session: `Notify*`, or EIS when [`eis::choose`] says so
/// for [`eis::INPUT_ENV`] and the portal's version. A failed EIS connection fails the start: the
/// portal takes no `Notify*` after `ConnectToEIS`, so the session could take no input.
async fn input_path(
    rd: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    streams: &[PortalStream],
) -> Result<Input, PortalError> {
    let setting = std::env::var(eis::INPUT_ENV).ok();
    let (path, note) = eis::choose(setting.as_deref(), rd.version());
    if let Some(note) = note {
        log(&note);
    }
    if path == InputPath::Notify {
        return Ok(Input::Notify);
    }
    // A failed call hands out no socket, so `Notify*` should still work (not verified on a
    // desktop); input goes there.
    let fd = match rd.connect_to_eis(session, Default::default()).await {
        Ok(fd) => fd,
        Err(e) => {
            log(&format!(
                "portal: ConnectToEIS: {e}; input goes through Notify*"
            ));
            return Ok(Input::Notify);
        }
    };
    let eis = Eis::connect(fd, streams.iter().map(Screen::from).collect())
        .await
        .map_err(|e| {
            PortalError::Failed(format!(
                "{e}; the portal takes no Notify* after ConnectToEIS, so the session could take \
                 no input"
            ))
        })?;
    log("portal: input goes through EIS");
    Ok(Input::Eis(Box::new(eis)))
}

impl PortalCalls for Ashpd {
    async fn start(&mut self, request: &Request) -> Result<Granted, PortalError> {
        if request.mode.allows_input() {
            self.remote(request).await
        } else {
            self.cast(request).await
        }
    }

    async fn input(&self, command: Command) -> Result<(), String> {
        let Some(Held::Remote(rd, session, input)) = &self.held else {
            return Err("this portal session has no input (view mode)".into());
        };
        match input {
            Input::Notify => {}
            Input::Eis(eis) => return eis.send(&command),
        }
        let state = |down| {
            if down {
                KeyState::Pressed
            } else {
                KeyState::Released
            }
        };
        let result = match command {
            Command::Pointer { node, x, y } => {
                rd.notify_pointer_motion_absolute(session, node, x, y, Default::default())
                    .await
            }
            Command::Button { code, down } => {
                let code = i32::try_from(code).map_err(|_| format!("button code {code}"))?;
                rd.notify_pointer_button(session, code, state(down), Default::default())
                    .await
            }
            Command::Wheel { axis, steps } => {
                let axis = match axis {
                    Scroll::Vertical => Axis::Vertical,
                    Scroll::Horizontal => Axis::Horizontal,
                };
                rd.notify_pointer_axis_discrete(session, axis, steps, Default::default())
                    .await
            }
            Command::Key { code, down } => {
                let code = i32::try_from(code).map_err(|_| format!("key code {code}"))?;
                rd.notify_keyboard_keycode(session, code, state(down), Default::default())
                    .await
            }
            Command::Text(steps) => {
                for (sym, keycode) in text_keys(&steps) {
                    for down in [true, false] {
                        let sent = if keycode {
                            rd.notify_keyboard_keycode(
                                session,
                                sym,
                                state(down),
                                Default::default(),
                            )
                            .await
                        } else {
                            rd.notify_keyboard_keysym(session, sym, state(down), Default::default())
                                .await
                        };
                        sent.map_err(|e| format!("portal text: {e}"))?;
                    }
                }
                Ok(())
            }
        };
        result.map_err(|e| format!("portal input: {e}"))
    }

    async fn close(&mut self) {
        let result = match self.held.take() {
            Some(Held::Cast(s)) => s.close().await,
            Some(Held::Remote(_, s, input)) => {
                // After the releases (`super::session`), before the session goes.
                if let Input::Eis(eis) = &input {
                    eis.stop();
                }
                s.close().await
            }
            None => return,
        };
        if let Err(e) = result {
            log(&format!("portal: closing the session: {e}"));
        }
    }

    async fn closed(&self) {
        match &self.held {
            Some(Held::Cast(s)) => until_closed(s).await,
            // The EIS events (seats, devices) are read while the session runs; the session ends
            // when the EIS server ends the connection.
            Some(Held::Remote(_, s, Input::Eis(eis))) => {
                tokio::select! {
                    () = until_closed(s) => {}
                    () = eis.run() => {
                        // The portal session still runs: close it here, because the caller
                        // takes this return for a session the desktop closed.
                        if let Err(e) = s.close().await {
                            log(&format!("portal: closing the session after EIS ended: {e}"));
                        }
                    }
                }
            }
            Some(Held::Remote(_, s, _)) => until_closed(s).await,
            None => std::future::pending().await,
        }
    }
}

/// Returns on the `Closed` signal of `session`, or when the signals end (the bus connection is
/// gone, and the portal closes the sessions of a peer that left): the session is over either
/// way. Never returns when the signal cannot be received.
async fn until_closed<T: SessionPortal>(session: &Session<T>) {
    match session.receive_closed().await {
        Ok(signal) => {
            let mut signal = std::pin::pin!(signal);
            std::future::poll_fn(|cx| signal.as_mut().poll_next(cx)).await;
        }
        Err(e) => {
            log(&format!(
                "portal: the session's Closed signal: {e}; a session the desktop ends is not \
                 noticed"
            ));
            std::future::pending().await
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::input::text_steps;

    #[test]
    fn a_text_goes_to_the_portal_as_keysyms_with_enter_and_tab_as_key_codes() {
        assert_eq!(
            text_keys(&text_steps("aə\nş\tЖ")),
            vec![
                (0x61, false),
                (0x0100_0259, false),
                // KEY_ENTER and KEY_TAB of linux/input-event-codes.h.
                (28, true),
                (0x0100_015F, false),
                (15, true),
                (0x0100_0416, false),
            ]
        );
        assert!(text_keys(&[]).is_empty());
    }
}
