//! Input through EIS (ADR 0028, Plan step 7): the RemoteDesktop portal's `ConnectToEIS` gives a
//! socket to the compositor's EIS server, and `reis` speaks libei's protocol on it.
//!
//! `Notify*` stays the default. EIS is used only when the person sets
//! `DEVICEMESH_WAYLAND_INPUT=eis` and the portal's RemoteDesktop is version 2 or later
//! ([`choose`]). The portal allows `ConnectToEIS` once per session and fails every `Notify*`
//! call after it, so the choice is made once, right after `Start`, and holds for the session.
//!
//! The protocol side is [`Eis`]; what it sends for each [`Command`] is decided by [`Devices`],
//! which knows the EIS devices by a handle and so is tested without a compositor.
//!
//! - Pointer: an absolute position on the device region of the stream under the pointer. The
//!   region is found by the stream's `mapping_id` (the portal's ScreenCast streams carry one for
//!   this), else by the stream's position, else it is the only region there is. The position in
//!   the stream's logical size becomes the region's offset plus that position, kept inside the
//!   region.
//! - Buttons and keys: the same evdev codes as `Notify*` ([`crate::evdev`]).
//! - Wheel: discrete steps of 120, libei's unit for one wheel click; positive is down and right,
//!   as for `NotifyPointerAxisDiscrete`.
//!
//! The keys and buttons still down at the end of a stream are released by the portal thread
//! through the same path ([`super::session`]), and [`Eis::stop`] ends the emulation of every
//! device before the portal session closes. When the EIS server ends the connection, the
//! session ends too ([`Eis::run`]), as `ConnectToEIS`'s documentation asks.

use super::PortalStream;
use super::pipewire::Throttled;
use super::portal::{Command, Scroll};
use crate::log;
use reis::ei;
use reis::enumflags2::BitFlags;
use reis::event::{DeviceCapability as Cap, EiEvent};
use std::cell::{Cell, RefCell};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The environment variable that turns EIS on: `eis`. `notify`, empty or unset keep `Notify*`.
pub const INPUT_ENV: &str = "DEVICEMESH_WAYLAND_INPUT";
/// The RemoteDesktop version that has `ConnectToEIS`.
pub const EIS_VERSION: u32 = 2;
/// The name this client gives the EIS server.
const CLIENT_NAME: &str = "devicemesh-desktop-wayland";
/// How long the handshake on the EIS socket may take.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// libei's unit for one wheel click (`ei_scroll.scroll_discrete`).
pub const WHEEL_STEP: i32 = 120;

/// The capabilities this client binds: what [`Command`] needs.
fn wanted() -> BitFlags<Cap> {
    Cap::PointerAbsolute | Cap::Button | Cap::Scroll | Cap::Keyboard
}

/// How input reaches the compositor in one RemoteDesktop session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPath {
    /// `NotifyPointerMotionAbsolute`, `NotifyPointerButton`, `NotifyPointerAxisDiscrete`,
    /// `NotifyKeyboardKeycode` (ADR 0028, Decision 5).
    Notify,
    /// `ConnectToEIS` and libei's protocol.
    Eis,
}

/// The input path for `setting` (the value of [`INPUT_ENV`]) and the portal's RemoteDesktop
/// `version`, with a line to log when the setting is not followed. EIS only when asked for and
/// offered: `Notify*` works on every RemoteDesktop portal, and after `ConnectToEIS` it cannot be
/// used again in the session, so EIS is never tried on a guess.
pub fn choose(setting: Option<&str>, version: u32) -> (InputPath, Option<String>) {
    let setting = setting.map(|s| s.trim().to_ascii_lowercase());
    match setting.as_deref() {
        None | Some("" | "notify") => (InputPath::Notify, None),
        Some("eis") if version >= EIS_VERSION => (InputPath::Eis, None),
        Some("eis") => (
            InputPath::Notify,
            Some(format!(
                "portal: {INPUT_ENV}=eis, but the portal's RemoteDesktop is version {version} \
                 and ConnectToEIS needs {EIS_VERSION}; input goes through Notify*"
            )),
        ),
        Some(other) => (
            InputPath::Notify,
            Some(format!(
                "portal: {INPUT_ENV}={other:?} is neither \"eis\" nor \"notify\"; input goes \
                 through Notify*"
            )),
        ),
    }
}

/// A granted stream as EIS needs it, to find its region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub node: u32,
    pub mapping_id: Option<String>,
    pub position: Option<(i32, i32)>,
}

impl From<&PortalStream> for Screen {
    fn from(s: &PortalStream) -> Self {
        Self {
            node: s.node,
            mapping_id: s.mapping_id.clone(),
            position: s.position,
        }
    }
}

/// A region of an absolute pointer device, in the compositor's logical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub mapping_id: Option<String>,
}

impl From<&reis::event::Region> for Area {
    fn from(r: &reis::event::Region) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
            mapping_id: r.mapping_id.clone(),
        }
    }
}

/// One event for one EIS device.
#[derive(Clone, Debug, PartialEq)]
pub enum Emit {
    /// `ei_pointer_absolute.motion_absolute`, in logical pixels.
    Motion { x: f32, y: f32 },
    /// `ei_button.button` with an evdev code.
    Button { code: u32, press: bool },
    /// `ei_scroll.scroll_discrete`, in 120ths of a wheel click.
    Scroll { dx: i32, dy: i32 },
    /// `ei_keyboard.key` with an evdev code.
    Key { code: u32, press: bool },
}

/// Why a [`Command`] is not sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// No device that may emulate now has this capability.
    NoDevice(&'static str),
    /// No region matches the stream with this node.
    NoRegion(u32),
    /// EIS takes key codes only, so a text is not typed.
    Text,
}

impl std::fmt::Display for Skip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDevice(what) => write!(f, "EIS: no {what} device is ready; input dropped"),
            Self::Text => write!(
                f,
                "EIS: a text cannot be typed with key codes only; dropped"
            ),
            Self::NoRegion(node) => {
                write!(
                    f,
                    "EIS: no device region for stream {node}; pointer motion dropped"
                )
            }
        }
    }
}

struct Known<D> {
    handle: D,
    caps: BitFlags<Cap>,
    areas: Vec<Area>,
    /// Resumed by the server and `start_emulating` sent.
    emulating: bool,
}

/// The EIS devices the server announced, by handle, and what each [`Command`] becomes.
pub struct Devices<D> {
    known: Vec<Known<D>>,
}

impl<D> Default for Devices<D> {
    fn default() -> Self {
        Self { known: Vec::new() }
    }
}

impl<D: Clone + PartialEq> Devices<D> {
    /// A device was added (paused, as libei adds every device).
    pub fn added(&mut self, handle: D, caps: BitFlags<Cap>, areas: Vec<Area>) {
        self.removed(&handle);
        self.known.push(Known {
            handle,
            caps,
            areas,
            emulating: false,
        });
    }

    /// The server resumed a device. True when the client should now send `start_emulating`.
    pub fn resumed(&mut self, handle: &D) -> bool {
        match self.known.iter_mut().find(|k| k.handle == *handle) {
            Some(k) if !k.emulating => {
                k.emulating = true;
                true
            }
            _ => false,
        }
    }

    /// The server paused a device: nothing may be sent on it until it is resumed.
    pub fn paused(&mut self, handle: &D) {
        if let Some(k) = self.known.iter_mut().find(|k| k.handle == *handle) {
            k.emulating = false;
        }
    }

    pub fn removed(&mut self, handle: &D) {
        self.known.retain(|k| k.handle != *handle);
    }

    /// The devices that emulate now, which stop emulating: [`Eis::stop`] sends
    /// `stop_emulating` on each.
    pub fn stop_all(&mut self) -> Vec<D> {
        (self.known.iter_mut())
            .filter(|k| k.emulating)
            .map(|k| {
                k.emulating = false;
                k.handle.clone()
            })
            .collect()
    }

    fn ready(&self, cap: Cap) -> impl Iterator<Item = &Known<D>> {
        self.known
            .iter()
            .filter(move |k| k.emulating && k.caps.contains(cap))
    }

    fn first(&self, cap: Cap, what: &'static str) -> Result<D, Skip> {
        self.ready(cap)
            .next()
            .map(|k| k.handle.clone())
            .ok_or(Skip::NoDevice(what))
    }

    /// The device and the event for `command`. `screens` are the session's granted streams.
    pub fn plan(&self, screens: &[Screen], command: &Command) -> Result<(D, Emit), Skip> {
        match *command {
            Command::Pointer { node, x, y } => self.pointer(screens, node, x, y),
            Command::Button { code, down } => Ok((
                self.first(Cap::Button, "button")?,
                Emit::Button { code, press: down },
            )),
            Command::Wheel { axis, steps } => {
                let value = steps.saturating_mul(WHEEL_STEP);
                let (dx, dy) = match axis {
                    Scroll::Vertical => (0, value),
                    Scroll::Horizontal => (value, 0),
                };
                Ok((self.first(Cap::Scroll, "scroll")?, Emit::Scroll { dx, dy }))
            }
            Command::Key { code, down } => Ok((
                self.first(Cap::Keyboard, "keyboard")?,
                Emit::Key { code, press: down },
            )),
            Command::Text(_) => Err(Skip::Text),
        }
    }

    fn pointer(&self, screens: &[Screen], node: u32, x: f64, y: f64) -> Result<(D, Emit), Skip> {
        let devices: Vec<&Known<D>> = self.ready(Cap::PointerAbsolute).collect();
        if devices.is_empty() {
            return Err(Skip::NoDevice("absolute pointer"));
        }
        let areas: Vec<(&Known<D>, &Area)> = devices
            .iter()
            .flat_map(|k| k.areas.iter().map(move |a| (*k, a)))
            .filter(|(_, a)| a.width > 0 && a.height > 0)
            .collect();
        let screen = screens.iter().find(|s| s.node == node);
        let by_id = screen.and_then(|s| s.mapping_id.as_deref()).and_then(|id| {
            areas
                .iter()
                .find(|(_, a)| a.mapping_id.as_deref() == Some(id))
        });
        let by_position = || {
            let (px, py) = screen?.position?;
            areas
                .iter()
                .find(|(_, a)| i64::from(a.x) == i64::from(px) && i64::from(a.y) == i64::from(py))
        };
        let only = || match areas.as_slice() {
            [one] => Some(one),
            _ => None,
        };
        if let Some((k, a)) = by_id.or_else(by_position).or_else(only) {
            let inside = |v: f64, size: u32| v.clamp(0.0, f64::from(size - 1));
            let motion = Emit::Motion {
                x: (f64::from(a.x) + inside(x, a.width)) as f32,
                y: (f64::from(a.y) + inside(y, a.height)) as f32,
            };
            return Ok((k.handle.clone(), motion));
        }
        // A device with no region takes any position in the compositor's logical space (libei);
        // the stream's position places the pointer there (not verified on a desktop).
        if let (Some(k), Some((px, py))) = (
            devices.iter().find(|k| k.areas.is_empty()),
            screen.and_then(|s| s.position),
        ) {
            let motion = Emit::Motion {
                x: (f64::from(px) + x.max(0.0)) as f32,
                y: (f64::from(py) + y.max(0.0)) as f32,
            };
            return Ok((k.handle.clone(), motion));
        }
        Err(Skip::NoRegion(node))
    }
}

/// The libei client of one RemoteDesktop session.
pub struct Eis {
    connection: reis::event::Connection,
    /// Taken by [`Eis::run`], which reads it until the connection ends.
    events: Cell<Option<reis::tokio::EiConvertEventStream>>,
    state: RefCell<State>,
}

struct State {
    devices: Devices<reis::event::Device>,
    screens: Vec<Screen>,
    sequence: u32,
    /// The server or the socket ended the connection: nothing more can be sent.
    ended: bool,
    skipped: Throttled,
}

impl Eis {
    /// The handshake on the socket `ConnectToEIS` returned, as a sender.
    pub async fn connect(fd: OwnedFd, screens: Vec<Screen>) -> Result<Self, String> {
        let context = ei::Context::new(UnixStream::from(fd)).map_err(|e| format!("EIS: {e}"))?;
        let handshake = context.handshake_tokio(CLIENT_NAME, ei::handshake::ContextType::Sender);
        let (connection, events) = tokio::time::timeout(HANDSHAKE, handshake)
            .await
            .map_err(|_| format!("EIS: no handshake within {} s", HANDSHAKE.as_secs()))?
            .map_err(|e| format!("EIS handshake: {e}"))?;
        Ok(Self {
            connection,
            events: Cell::new(Some(events)),
            state: RefCell::new(State {
                devices: Devices::default(),
                screens,
                sequence: 1,
                ended: false,
                skipped: Throttled::default(),
            }),
        })
    }

    /// Send one input event. A command no device can take now is dropped and logged at most
    /// once a minute; an error means the connection is gone.
    pub fn send(&self, command: &Command) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        if state.ended {
            return Err("EIS: the connection ended".into());
        }
        let (device, emit) = match state.devices.plan(&state.screens, command) {
            Ok(planned) => planned,
            Err(skip) => {
                if let Some(line) = state.skipped.note(Instant::now(), &skip.to_string()) {
                    log(&line);
                }
                return Ok(());
            }
        };
        drop(state);
        emit_on(&device, &emit)?;
        device
            .device()
            .frame(self.connection.serial(), now_micros());
        self.connection
            .flush()
            .map_err(|e| format!("EIS: sending: {e}"))
    }

    /// Read the server's events (seats to bind, devices to start) until the connection ends.
    /// Then it returns: the portal's `ConnectToEIS` says the session should be closed when the
    /// EIS implementation disconnects. Called a second time, it returns at once.
    pub async fn run(&self) {
        use ashpd::zbus::export::futures_core::Stream;
        if let Some(events) = self.events.take() {
            let mut events = std::pin::pin!(events);
            while !self.state.borrow().ended {
                let next = std::future::poll_fn(|cx| events.as_mut().poll_next(cx)).await;
                match next {
                    Some(Ok(event)) => self.handle(event),
                    Some(Err(e)) => {
                        log(&format!("EIS: {e}"));
                        break;
                    }
                    None => {
                        log("EIS: the server closed the connection");
                        break;
                    }
                }
            }
        }
        self.state.borrow_mut().ended = true;
    }

    fn handle(&self, event: EiEvent) {
        let mut state = self.state.borrow_mut();
        match event {
            EiEvent::SeatAdded(e) => e.seat.bind_capabilities(wanted()),
            EiEvent::DeviceAdded(e) => {
                let device = e.device;
                let caps = wanted()
                    .iter()
                    .filter(|&c| device.has_capability(c))
                    .collect();
                let areas = device.regions().iter().map(Area::from).collect();
                state.devices.added(device, caps, areas);
            }
            EiEvent::DeviceResumed(e) => {
                if state.devices.resumed(&e.device) {
                    e.device.device().start_emulating(e.serial, state.sequence);
                    state.sequence = state.sequence.wrapping_add(1);
                }
            }
            EiEvent::DevicePaused(e) => state.devices.paused(&e.device),
            EiEvent::DeviceRemoved(e) => state.devices.removed(&e.device),
            EiEvent::Disconnected(e) => {
                log(&format!(
                    "EIS: disconnected ({:?}{})",
                    e.reason,
                    e.explanation.map(|s| format!(": {s}")).unwrap_or_default()
                ));
                state.ended = true;
            }
            _ => {}
        }
        drop(state);
        if let Err(e) = self.connection.flush() {
            log(&format!("EIS: sending: {e}"));
        }
    }

    /// End the emulation of every device; called before the portal session closes, after the
    /// keys and buttons still down were released.
    pub fn stop(&self) {
        let mut state = self.state.borrow_mut();
        if state.ended {
            return;
        }
        let serial = self.connection.serial();
        for device in state.devices.stop_all() {
            device.device().stop_emulating(serial);
        }
        drop(state);
        let _ = self.connection.flush();
    }
}

fn emit_on(device: &reis::event::Device, emit: &Emit) -> Result<(), String> {
    fn on<T: ei::Interface>(device: &reis::event::Device) -> Result<T, String> {
        device
            .interface::<T>()
            .ok_or_else(|| format!("EIS: the device has no {}", T::NAME))
    }
    match *emit {
        Emit::Motion { x, y } => on::<ei::PointerAbsolute>(device)?.motion_absolute(x, y),
        Emit::Button { code, press } => {
            let state = if press {
                ei::button::ButtonState::Press
            } else {
                ei::button::ButtonState::Released
            };
            on::<ei::Button>(device)?.button(code, state);
        }
        Emit::Scroll { dx, dy } => on::<ei::Scroll>(device)?.scroll_discrete(dx, dy),
        Emit::Key { code, press } => {
            let state = if press {
                ei::keyboard::KeyState::Press
            } else {
                ei::keyboard::KeyState::Released
            };
            on::<ei::Keyboard>(device)?.key(code, state);
        }
    }
    Ok(())
}

/// `CLOCK_MONOTONIC` in microseconds, libei's event time.
fn now_micros() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let secs = u64::try_from(t.tv_sec).unwrap_or(0);
    let micros = u64::try_from(t.tv_nsec).unwrap_or(0) / 1_000;
    secs.saturating_mul(1_000_000).saturating_add(micros)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn caps(list: &[Cap]) -> BitFlags<Cap> {
        list.iter().copied().collect()
    }

    fn area(x: u32, y: u32, width: u32, height: u32, id: Option<&str>) -> Area {
        Area {
            x,
            y,
            width,
            height,
            mapping_id: id.map(str::to_owned),
        }
    }

    fn screen(node: u32, id: Option<&str>, position: Option<(i32, i32)>) -> Screen {
        Screen {
            node,
            mapping_id: id.map(str::to_owned),
            position,
        }
    }

    fn pointer(node: u32, x: f64, y: f64) -> Command {
        Command::Pointer { node, x, y }
    }

    fn motion(x: f32, y: f32) -> Emit {
        Emit::Motion { x, y }
    }

    /// A pointer device (absolute, buttons, wheel) with `areas` and a keyboard, both resumed.
    fn devices(areas: Vec<Area>) -> Devices<&'static str> {
        let mut d = Devices::default();
        d.added(
            "pointer",
            caps(&[Cap::PointerAbsolute, Cap::Button, Cap::Scroll]),
            areas,
        );
        d.added("keyboard", caps(&[Cap::Keyboard]), vec![]);
        assert!(d.resumed(&"pointer"));
        assert!(d.resumed(&"keyboard"));
        d
    }

    #[test]
    fn notify_stays_the_default_and_eis_needs_the_setting_and_version_2() {
        use InputPath::{Eis, Notify};
        let cases: [(Option<&str>, u32, InputPath, bool); 10] = [
            (None, 2, Notify, false),
            (None, 1, Notify, false),
            (Some(""), 2, Notify, false),
            (Some("notify"), 2, Notify, false),
            (Some("eis"), 2, Eis, false),
            (Some(" EIS\n"), 3, Eis, false),
            // Asked for, not offered: Notify*, with a line saying why.
            (Some("eis"), 1, Notify, true),
            (Some("eis"), 0, Notify, true),
            // Anything else is not a reason to try EIS.
            (Some("yes"), 2, Notify, true),
            (Some("libei"), 2, Notify, true),
        ];
        for (setting, version, path, noted) in cases {
            let (got, note) = choose(setting, version);
            assert_eq!(got, path, "{setting:?} at version {version}");
            assert_eq!(note.is_some(), noted, "{setting:?} at version {version}");
        }
        let (_, note) = choose(Some("eis"), 1);
        assert!(note.unwrap().contains("version 1"));
    }

    #[test]
    fn a_stream_finds_its_region_by_mapping_id_then_position_then_as_the_only_one() {
        let d = devices(vec![
            area(0, 0, 1920, 1080, Some("left")),
            area(1920, 0, 1280, 1024, Some("right")),
        ]);
        // By mapping_id, also when the positions say otherwise.
        let screens = [
            screen(50, Some("right"), Some((0, 0))),
            screen(51, None, Some((0, 0))),
            screen(52, None, None),
        ];
        assert_eq!(
            d.plan(&screens, &pointer(50, 10.0, 20.5)),
            Ok(("pointer", motion(1930.0, 20.5)))
        );
        // By position when the stream has no mapping_id.
        assert_eq!(
            d.plan(&screens, &pointer(51, 10.0, 20.0)),
            Ok(("pointer", motion(10.0, 20.0)))
        );
        // Two regions, nothing to tell them apart: dropped rather than guessed.
        assert_eq!(
            d.plan(&screens, &pointer(52, 1.0, 1.0)),
            Err(Skip::NoRegion(52))
        );
        assert_eq!(
            d.plan(&screens, &pointer(99, 1.0, 1.0)),
            Err(Skip::NoRegion(99))
        );
        // One region: every stream goes there.
        let one = devices(vec![area(0, 0, 800, 600, Some("other"))]);
        assert_eq!(
            one.plan(&screens, &pointer(52, 5.0, 6.0)),
            Ok(("pointer", motion(5.0, 6.0)))
        );
    }

    #[test]
    fn a_position_is_kept_inside_its_region() {
        let d = devices(vec![
            area(100, 50, 800, 600, Some("a")),
            area(0, 0, 0, 0, Some("empty")),
        ]);
        let screens = [screen(7, Some("a"), None), screen(8, Some("empty"), None)];
        let at = |x, y| d.plan(&screens, &pointer(7, x, y)).unwrap().1;
        assert_eq!(at(-5.0, -1.0), motion(100.0, 50.0));
        assert_eq!(at(799.5, 599.0), motion(899.0, 649.0));
        assert_eq!(at(5000.0, 9000.0), motion(899.0, 649.0));
        // A region without a size is never used; the one other region is.
        assert_eq!(
            d.plan(&screens, &pointer(8, 1.0, 1.0)).unwrap().1,
            motion(101.0, 51.0)
        );
    }

    #[test]
    fn a_device_without_regions_takes_the_streams_desktop_position() {
        let d = devices(vec![]);
        let screens = [screen(7, None, Some((1920, 0))), screen(8, None, None)];
        assert_eq!(
            d.plan(&screens, &pointer(7, 10.0, -3.0)),
            Ok(("pointer", motion(1930.0, 0.0)))
        );
        assert_eq!(
            d.plan(&screens, &pointer(8, 10.0, 3.0)),
            Err(Skip::NoRegion(8))
        );
    }

    #[test]
    fn buttons_keys_and_the_wheel_go_to_a_device_with_that_capability() {
        let d = devices(vec![area(0, 0, 800, 600, None)]);
        let plan = |c: Command| d.plan(&[], &c);
        assert_eq!(
            plan(Command::Button {
                code: 0x111,
                down: true
            }),
            Ok((
                "pointer",
                Emit::Button {
                    code: 0x111,
                    press: true
                }
            ))
        );
        assert_eq!(
            plan(Command::Key {
                code: 30,
                down: false
            }),
            Ok((
                "keyboard",
                Emit::Key {
                    code: 30,
                    press: false
                }
            ))
        );
        // A text: EIS has key codes only, so it is dropped with a line in the log.
        assert_eq!(
            plan(Command::Text(crate::input::text_steps("ə"))),
            Err(Skip::Text)
        );
        // Wayland's direction (positive is down and right), in 120ths of a click.
        let wheel = |axis, steps| plan(Command::Wheel { axis, steps }).unwrap().1;
        assert_eq!(wheel(Scroll::Vertical, 2), Emit::Scroll { dx: 0, dy: 240 });
        assert_eq!(
            wheel(Scroll::Horizontal, -1),
            Emit::Scroll { dx: -120, dy: 0 }
        );
        assert_eq!(
            wheel(Scroll::Vertical, i32::MAX),
            Emit::Scroll {
                dx: 0,
                dy: i32::MAX
            }
        );
    }

    #[test]
    fn nothing_is_sent_on_a_device_that_is_not_resumed_or_is_gone() {
        let mut d = Devices::default();
        d.added("keyboard", caps(&[Cap::Keyboard]), vec![]);
        let key = Command::Key {
            code: 30,
            down: true,
        };
        // Added devices are paused until the server resumes them.
        assert_eq!(d.plan(&[], &key), Err(Skip::NoDevice("keyboard")));
        assert!(d.resumed(&"keyboard"));
        // A second resume does not start the emulation again.
        assert!(!d.resumed(&"keyboard"));
        assert!(d.plan(&[], &key).is_ok());
        d.paused(&"keyboard");
        assert_eq!(d.plan(&[], &key), Err(Skip::NoDevice("keyboard")));
        assert!(d.resumed(&"keyboard"));
        d.removed(&"keyboard");
        assert_eq!(d.plan(&[], &key), Err(Skip::NoDevice("keyboard")));
        assert!(!d.resumed(&"keyboard"));
        // No pointer device at all.
        assert_eq!(
            d.plan(&[], &pointer(1, 0.0, 0.0)),
            Err(Skip::NoDevice("absolute pointer"))
        );
        assert_eq!(
            d.plan(
                &[],
                &Command::Button {
                    code: 0x110,
                    down: false
                }
            ),
            Err(Skip::NoDevice("button"))
        );
    }

    #[test]
    fn stopping_ends_the_emulation_of_every_resumed_device_once() {
        let mut d = devices(vec![]);
        d.added("paused", caps(&[Cap::Keyboard]), vec![]);
        assert_eq!(d.stop_all(), vec!["pointer", "keyboard"]);
        assert!(d.stop_all().is_empty());
        // A device added again replaces the old entry.
        d.added("keyboard", caps(&[Cap::Keyboard]), vec![]);
        assert!(d.resumed(&"keyboard"));
        assert_eq!(d.stop_all(), vec!["keyboard"]);
    }

    #[test]
    fn a_stream_of_the_portal_keeps_its_mapping_id_for_eis() {
        let stream = PortalStream {
            node: 44,
            position: Some((10, 20)),
            size: Some((800, 600)),
            mapping_id: Some("m-44".into()),
        };
        assert_eq!(
            Screen::from(&stream),
            screen(44, Some("m-44"), Some((10, 20)))
        );
    }

    /// An EIS server made with reis's own server side, on one end of a socket pair: it offers a
    /// seat, adds an absolute pointer (region 800x600 at 100,0 with the mapping id `stream-7`,
    /// buttons, wheel) and a keyboard when the client binds, resumes both, and records what the
    /// client sends until the client goes. `ready` fires once the client started both devices;
    /// with `hang_up` the server then ends the connection.
    fn fake_server(
        socket: UnixStream,
        ready: tokio::sync::oneshot::Sender<()>,
        hang_up: bool,
    ) -> std::thread::JoinHandle<Vec<String>> {
        use reis::PendingRequestResult;
        use reis::eis::{self, device::DeviceType};
        use reis::handshake::EisHandshaker;
        use reis::request::{EisRequest, EisRequestConverter};
        std::thread::spawn(move || {
            let mut ready = Some(ready);
            let context = eis::Context::new(socket).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            // Reads what came (reis answers 0 when nothing came yet and an error at the end);
            // false when the client is gone.
            let read = || {
                assert!(Instant::now() < deadline, "the fake EIS server timed out");
                match context.read() {
                    Ok(0) => {
                        std::thread::sleep(Duration::from_millis(2));
                        true
                    }
                    Ok(_) => true,
                    Err(_) => false,
                }
            };
            let mut handshaker = EisHandshaker::new(&context, 1);
            let resp = 'handshake: loop {
                assert!(read(), "the client left during the handshake");
                while let Some(PendingRequestResult::Request(r)) = context.pending_request() {
                    if let Some(resp) = handshaker.handle_request(r).unwrap() {
                        break 'handshake resp;
                    }
                }
            };
            assert_eq!(resp.context_type, ei::handshake::ContextType::Sender);
            let mut converter = EisRequestConverter::new(&context, resp, 1);
            let connection = converter.handle().clone();
            let _seat = connection.add_seat(Some("seat0"), wanted());
            connection.flush().unwrap();
            let mut seen = Vec::new();
            let name = |d: &reis::request::Device| d.name().unwrap_or("?").to_owned();
            while read() && !(hang_up && ready.is_none()) {
                while let Some(PendingRequestResult::Request(r)) = context.pending_request() {
                    converter.handle_request(r).unwrap();
                }
                while let Some(request) = converter.next_request() {
                    match request {
                        EisRequest::Bind(bind) => {
                            seen.push(format!("bind {:?}", bind.capabilities == wanted()));
                            let pointer = bind.seat.add_device(
                                Some("pointer"),
                                DeviceType::Virtual,
                                Cap::PointerAbsolute | Cap::Button | Cap::Scroll,
                                |d| {
                                    d.device().region_mapping_id("stream-7");
                                    d.device().region(100, 0, 800, 600, 1.0);
                                },
                            );
                            pointer.resumed();
                            let keyboard = bind.seat.add_device(
                                Some("keyboard"),
                                DeviceType::Virtual,
                                Cap::Keyboard.into(),
                                |_| {},
                            );
                            keyboard.resumed();
                        }
                        EisRequest::DeviceStartEmulating(e) => {
                            seen.push(format!("start {}", name(&e.device)));
                            if seen.iter().filter(|s| s.starts_with("start")).count() == 2
                                && let Some(ready) = ready.take()
                            {
                                let _ = ready.send(());
                            }
                        }
                        EisRequest::DeviceStopEmulating(e) => {
                            seen.push(format!("stop {}", name(&e.device)));
                        }
                        EisRequest::PointerMotionAbsolute(e) => {
                            seen.push(format!("motion {} {}", e.dx_absolute, e.dy_absolute));
                        }
                        EisRequest::Button(e) => {
                            seen.push(format!("button {:#x} {:?}", e.button, e.state));
                        }
                        EisRequest::ScrollDiscrete(e) => {
                            seen.push(format!("wheel {} {}", e.discrete_dx, e.discrete_dy));
                        }
                        EisRequest::KeyboardKey(e) => {
                            seen.push(format!("key {} {:?}", e.key, e.state));
                        }
                        _ => {}
                    }
                }
                let _ = connection.flush();
            }
            seen
        })
    }

    /// The portal of one EIS session, as `Ashpd` uses [`Eis`]: input to it, `stop` at close,
    /// its events read while the session runs.
    struct EisPortal {
        client: Option<UnixStream>,
        eis: Option<Eis>,
    }

    impl super::super::portal::PortalCalls for EisPortal {
        async fn start(
            &mut self,
            _: &crate::wayland_consent::Request,
        ) -> Result<super::super::portal::Granted, crate::wayland_consent::PortalError> {
            let client = self.client.take().unwrap();
            let stream = PortalStream {
                node: 7,
                position: Some((100, 0)),
                size: Some((800, 600)),
                mapping_id: Some("stream-7".into()),
            };
            self.eis = Some(
                Eis::connect(client.into(), vec![Screen::from(&stream)])
                    .await
                    .unwrap(),
            );
            let (remote, _) = UnixStream::pair().unwrap();
            Ok(super::super::portal::Granted {
                streams: vec![stream],
                remote: remote.into(),
                restore_token: None,
            })
        }

        async fn input(&self, command: Command) -> Result<(), String> {
            self.eis.as_ref().unwrap().send(&command)
        }

        async fn close(&mut self) {
            self.eis.as_ref().unwrap().stop();
        }

        async fn closed(&self) {
            self.eis.as_ref().unwrap().run().await;
        }
    }

    #[tokio::test]
    async fn input_reaches_an_eis_server_and_held_keys_are_released_at_the_end() {
        use crate::wayland_consent::{PersistMode, Request};
        use devicemesh_protocol::DesktopMode;
        let (client, server) = UnixStream::pair().unwrap();
        let (ready, devices_started) = tokio::sync::oneshot::channel();
        let server = fake_server(server, ready, false);
        let portal = EisPortal {
            client: Some(client),
            eis: None,
        };
        let (mut commands, rx) = super::super::session::Commands::channel(16);
        let (reply, granted) = tokio::sync::oneshot::channel();
        let request = Request {
            mode: DesktopMode::Control,
            persist: PersistMode::DoNot,
            restore_token: None,
        };
        let session = super::super::session::serve(portal, &request, reply, rx);
        let stream = async move {
            granted.await.unwrap().unwrap();
            // The server resumes the devices after the bind; input goes once both started.
            devices_started.await.unwrap();
            for command in [
                pointer(7, 10.0, 20.0),
                pointer(7, 5000.0, -4.0),
                Command::Button {
                    code: 0x110,
                    down: true,
                },
                Command::Wheel {
                    axis: Scroll::Vertical,
                    steps: -1,
                },
                Command::Key {
                    code: 30,
                    down: true,
                },
                Command::Key {
                    code: 42,
                    down: true,
                },
                Command::Key {
                    code: 42,
                    down: false,
                },
            ] {
                commands.send(command).unwrap();
            }
            // The stream ends with a key and a button still down.
            drop(commands);
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(session, stream)
        })
        .await
        .unwrap();
        let seen = server.join().unwrap();
        assert_eq!(
            seen,
            [
                "bind true",
                "start pointer",
                "start keyboard",
                "motion 110 20",
                "motion 899 0",
                "button 0x110 Press",
                "wheel 0 -120",
                "key 30 Press",
                "key 42 Press",
                "key 42 Released",
                // At the end: what is still down is released, then every device stops.
                "key 30 Released",
                "button 0x110 Released",
                "stop pointer",
                "stop keyboard",
            ]
        );
    }

    #[tokio::test]
    async fn the_session_ends_when_the_eis_server_ends_the_connection() {
        use crate::wayland_consent::{PersistMode, Request};
        use devicemesh_protocol::DesktopMode;
        let (client, server) = UnixStream::pair().unwrap();
        let (ready, _devices_started) = tokio::sync::oneshot::channel();
        let server = fake_server(server, ready, true);
        let portal = EisPortal {
            client: Some(client),
            eis: None,
        };
        let (commands, rx) = super::super::session::Commands::channel(16);
        let (reply, granted) = tokio::sync::oneshot::channel();
        let request = Request {
            mode: DesktopMode::Control,
            persist: PersistMode::DoNot,
            restore_token: None,
        };
        // The portal thread's loop ends on its own, with the stream still there.
        let session = super::super::session::serve(portal, &request, reply, rx);
        tokio::time::timeout(Duration::from_secs(10), session)
            .await
            .unwrap();
        granted.await.unwrap().unwrap();
        assert!(commands.is_closed());
        assert_eq!(
            server.join().unwrap(),
            ["bind true", "start pointer", "start keyboard"]
        );
    }
}
